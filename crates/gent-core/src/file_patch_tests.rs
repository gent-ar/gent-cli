use super::{
    file_patch, file_patch_counts, file_patch_without_original, lacks_original, patch_of_file,
    redo_file_patch, undo_file_patch,
};

fn round_trip(before: Option<&str>, after: Option<&str>) {
    let patch = file_patch("src/a b.txt", before, after);
    assert_eq!(
        undo_file_patch(&patch, after),
        Some(before.map(str::to_owned)),
        "{patch}"
    );
    if let (Some(before), Some(after)) = (before, after) {
        assert_eq!(redo_file_patch(&patch, before).as_deref(), Some(after));
    }
}

#[test]
fn a_patch_gives_back_the_exact_text_whatever_its_line_endings() {
    let long = (0..60)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    for (before, after) in [
        (Some("one\r\ntwo\r\n"), Some("one\r\nTWO\r\n")),
        (Some("one\r\ntwo\r\n"), Some("one\ntwo\n")),
        (Some("no newline"), Some("no newline\n")),
        (Some("a\rb\nc"), Some("a\rB\nc\n\n")),
        (Some(""), Some("text\n")),
        (Some("text\n"), Some("")),
        (None, Some("made\n")),
        (None, Some("")),
        (Some("gone"), None),
        (Some(""), None),
        (Some("@@ -1 +1 @@\n--- a\n"), Some("\\ odd\n+++ b\n")),
    ] {
        round_trip(before, after);
    }
    let edited = long
        .replace("line 3\n", "")
        .replace("line 50\n", "line 50\nnew\n");
    round_trip(Some(&long), Some(&edited));
    assert!(file_patch("long", Some(&long), Some(&edited)).len() < long.len());
    assert_eq!(
        file_patch_counts(&file_patch("long", Some(&long), Some(&edited))),
        (1, 1)
    );
}

#[test]
fn a_file_that_is_not_what_the_patch_left_is_never_undone() {
    let patch = file_patch("a", Some("one\ntwo\n"), Some("ONE\ntwo\n"));
    for other in ["one\ntwo\n", "ONE\nother\n", "zero\nONE\ntwo\n", ""] {
        assert_eq!(undo_file_patch(&patch, Some(other)), None, "{other:?}");
    }
    assert_eq!(undo_file_patch(&patch, None), None);
    let deleted = file_patch("a", Some("one\n"), None);
    assert_eq!(undo_file_patch(&deleted, Some("written again\n")), None);
}

#[test]
fn codex_hunks_without_file_headers_are_understood() {
    let diff = "@@ -8,2 +8,2 @@\n eight\r\n-nine\r\n+NINE\r\n";
    let after = "1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\neight\r\nNINE\r\n";
    assert_eq!(
        undo_file_patch(diff, Some(after)),
        Some(Some(after.replace("NINE", "nine")))
    );
    let grown = "@@ -1 +1,2 @@\n-last\n\\ No newline at end of file\n+last\n+more\n";
    assert_eq!(
        undo_file_patch(grown, Some("last\nmore\n")),
        Some(Some("last".into()))
    );
}

#[test]
fn a_patch_without_its_original_shows_what_was_written_and_undoes_nothing() {
    let patch = file_patch_without_original("a", Some(Some("one\noriginal content unknown\n")));
    assert_eq!(
        patch,
        "diff --git a/a b/a\noriginal content unknown\n--- a/a\n+++ b/a\n@@ -0,0 +1,2 @@\n+one\n+original content unknown\n"
    );
    assert_eq!(file_patch_counts(&patch), (2, 0));
    assert!(lacks_original(&patch));
    assert_eq!(
        undo_file_patch(&patch, Some("one\noriginal content unknown\n")),
        None
    );
    for (after, rest) in [
        (Some(Some("")), ""),
        (Some(None), "deleted file mode 100644\n"),
        (None, ""),
    ] {
        assert_eq!(
            file_patch_without_original("a", after),
            format!("diff --git a/a b/a\noriginal content unknown\n{rest}")
        );
    }
    let known = file_patch("a", Some("x\n"), Some("original content unknown\n"));
    assert!(!lacks_original(&known));
}

#[test]
fn one_file_is_taken_out_of_a_patch_of_many() {
    let first = file_patch("b/a", Some("diff --git a/a b/a\n"), Some("x\n"));
    let second = file_patch("a", Some("1\n"), Some("2\n"));
    let third = file_patch("c", None, Some("3\n"));
    let whole = format!("{first}{second}{third}");
    for (path, patch) in [("b/a", &first), ("a", &second), ("c", &third)] {
        assert_eq!(patch_of_file(&whole, path), Some(patch.as_str()));
    }
    assert_eq!(patch_of_file(&whole, "missing"), None);
}
