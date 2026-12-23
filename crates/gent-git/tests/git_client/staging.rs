use gent_types::{WorkspaceGitErrorCode, WorkspaceGitOperation as Operation};

use crate::support::{Fixture, applied_status};

fn paths(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn stages_and_unstages_names_with_spaces_and_non_ascii_characters() {
    let fixture = Fixture::committed("r\u{e9}po with space");
    fixture.write("dir with space/caf\u{e9} \u{65e5}\u{672c}.txt", "one\n");
    assert_eq!(
        fixture.file("dir with space/caf\u{e9} \u{65e5}\u{672c}.txt"),
        Some(('?', '?'))
    );
    let status = applied_status(fixture.execute(Operation::Stage {
        paths: paths(&["dir with space/caf\u{e9} \u{65e5}\u{672c}.txt"]),
    }));
    assert_eq!(status.files[0].index_status, 'A');
    assert!(!status.repository_root.starts_with(r"\\?\"));
    let status = applied_status(fixture.execute(Operation::Unstage {
        paths: paths(&["dir with space/caf\u{e9} \u{65e5}\u{672c}.txt"]),
    }));
    assert_eq!(status.files[0].index_status, '?');
}

#[test]
fn a_partly_staged_file_reports_both_columns() {
    let fixture = Fixture::committed("partial");
    fixture.write("README.md", "hello\nstaged\n");
    fixture.execute(Operation::Stage {
        paths: paths(&["README.md"]),
    });
    fixture.write("README.md", "hello\nstaged\nunstaged\n");
    assert_eq!(fixture.file("README.md"), Some(('M', 'M')));
}

#[test]
fn unstaging_a_rename_restores_both_paths() {
    let fixture = Fixture::committed("rename");
    fixture.git(&["mv", "README.md", "GUIDE.md"]);
    let renamed = fixture.status();
    assert_eq!(renamed.files.len(), 1);
    assert_eq!(renamed.files[0].index_status, 'R');
    assert_eq!(renamed.files[0].original_path.as_deref(), Some("README.md"));
    let unstaged = applied_status(fixture.execute(Operation::Unstage {
        paths: paths(&["GUIDE.md"]),
    }));
    let mut columns = unstaged
        .files
        .iter()
        .map(|file| (file.path.as_str(), file.index_status, file.worktree_status))
        .collect::<Vec<_>>();
    columns.sort_unstable();
    assert_eq!(
        columns,
        vec![("GUIDE.md", '?', '?'), ("README.md", ' ', 'D')]
    );
}

#[test]
fn staging_works_in_a_repository_without_commits() {
    let fixture = Fixture::empty("unborn");
    fixture.write("first.txt", "first\n");
    fixture.write("second.txt", "second\n");
    let before = fixture.status();
    assert!(before.unborn);
    assert_eq!(before.branch.as_deref(), Some("main"));
    fixture.execute(Operation::StageAll);
    assert_eq!(fixture.file("first.txt"), Some(('A', ' ')));
    fixture.execute(Operation::Unstage {
        paths: paths(&["first.txt"]),
    });
    assert_eq!(fixture.file("first.txt"), Some(('?', '?')));
    assert_eq!(fixture.file("second.txt"), Some(('A', ' ')));
    fixture.execute(Operation::UnstageAll);
    assert_eq!(fixture.file("second.txt"), Some(('?', '?')));
    let history = fixture.execute(Operation::History {
        revision: None,
        skip: 0,
        limit: 10,
    });
    assert_eq!(
        history,
        gent_types::WorkspaceGitResult::History {
            commits: vec![],
            has_more: false
        }
    );
}

#[test]
fn crlf_files_stage_and_diff_without_normalizing_content() {
    let fixture = Fixture::committed("crlf");
    fixture.write("windows.txt", "one\r\ntwo\r\n");
    fixture.execute(Operation::StageAll);
    fixture.execute(Operation::Commit {
        message: "crlf".into(),
        amend: false,
    });
    fixture.write("windows.txt", "one\r\nthree\r\n");
    assert_eq!(fixture.file("windows.txt"), Some((' ', 'M')));
    let gent_types::WorkspaceGitResult::Diff { text, truncated } =
        fixture.execute(Operation::Diff {
            scope: gent_types::WorkspaceGitDiffScope::Worktree,
            path: Some("windows.txt".into()),
            commit: None,
            base: None,
            include_uncommitted: false,
        })
    else {
        panic!("expected a diff");
    };
    assert!(!truncated);
    assert!(text.contains("+three\r\n"), "{text}");
}

#[test]
fn discard_restores_tracked_files_and_deletes_untracked_ones_inside_the_repository_only() {
    let fixture = Fixture::committed("discard");
    fixture.write("README.md", "changed\n");
    fixture.write("new file.txt", "scratch\n");
    let status = applied_status(fixture.execute(Operation::Discard {
        paths: paths(&["README.md", "new file.txt"]),
    }));
    assert_eq!(status.files.len(), 0);
    assert!(!fixture.path("new file.txt").exists());
    let mut outside_paths = vec!["../escape.txt", "/etc/passwd", "a/../../b"];
    if cfg!(windows) {
        outside_paths.push("C:\\Windows\\win.ini");
    }
    for outside in outside_paths {
        let failure = gent_git::execute(
            &fixture.root,
            &Operation::Discard {
                paths: paths(&[outside]),
            },
        )
        .unwrap_err();
        assert_eq!(
            failure.code,
            WorkspaceGitErrorCode::InvalidPath,
            "{outside}"
        );
    }
}

#[test]
fn a_directory_outside_any_repository_has_no_status() {
    let directory = tempfile::tempdir().unwrap();
    assert_eq!(
        gent_git::execute(directory.path(), &Operation::Status).unwrap(),
        gent_types::WorkspaceGitResult::Status { status: None }
    );
    assert_eq!(
        gent_git::execute(directory.path(), &Operation::StageAll)
            .unwrap_err()
            .code,
        WorkspaceGitErrorCode::NotRepository
    );
}
