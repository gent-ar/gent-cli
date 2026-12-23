use gent_types::{
    WorkspaceGitDiffScope as Scope, WorkspaceGitOperation as Operation, WorkspaceGitResult,
};

use crate::support::Fixture;

fn diff(
    fixture: &Fixture,
    scope: Scope,
    path: Option<&str>,
    commit: Option<&str>,
) -> (String, bool) {
    match fixture.execute(Operation::Diff {
        scope,
        path: path.map(str::to_owned),
        commit: commit.map(str::to_owned),
        base: None,
        include_uncommitted: false,
    }) {
        WorkspaceGitResult::Diff { text, truncated } => (text, truncated),
        other => panic!("expected a diff, got {other:?}"),
    }
}

#[test]
fn an_untracked_file_diffs_as_added_content() {
    let fixture = Fixture::committed("untracked diff");
    fixture.write("notes/new file.txt", "fresh line\n");
    let (single, truncated) = diff(&fixture, Scope::Worktree, Some("notes/new file.txt"), None);
    assert!(!truncated);
    assert!(single.contains("+fresh line"), "{single}");
    assert!(single.contains("new file mode"), "{single}");
    fixture.write("README.md", "hello\nedited\n");
    let (whole, _) = diff(&fixture, Scope::Worktree, None, None);
    assert!(
        whole.contains("+edited") && whole.contains("+fresh line"),
        "{whole}"
    );
}

#[test]
fn many_untracked_files_diff_in_order_and_exactly_as_each_one_does_alone() {
    let fixture = Fixture::committed("many untracked");
    let names = (10..30)
        .map(|number| format!("notes/{number} file.txt"))
        .collect::<Vec<_>>();
    for name in &names {
        fixture.write(name, &format!("{name}\n"));
    }
    let alone = names
        .iter()
        .map(|name| diff(&fixture, Scope::Worktree, Some(name), None).0)
        .collect::<String>();
    assert_eq!(diff(&fixture, Scope::Worktree, None, None), (alone, false));
}

#[test]
fn staged_and_commit_diffs_show_their_own_side() {
    let fixture = Fixture::committed("scopes");
    fixture.write("README.md", "hello\nstaged\n");
    fixture.execute(Operation::StageAll);
    fixture.write("README.md", "hello\nstaged\nworktree\n");
    let (staged, _) = diff(&fixture, Scope::Staged, Some("README.md"), None);
    assert!(
        staged.contains("+staged") && !staged.contains("+worktree"),
        "{staged}"
    );
    let (worktree, _) = diff(&fixture, Scope::Worktree, Some("README.md"), None);
    assert!(
        worktree.contains("+worktree") && !worktree.contains("+staged"),
        "{worktree}"
    );
    let head = fixture.git(&["rev-parse", "HEAD"]);
    let (commit, _) = diff(&fixture, Scope::Commit, None, Some(head.trim()));
    assert!(commit.contains("+hello"), "{commit}");
}

#[test]
fn a_large_diff_is_truncated_with_a_flag_instead_of_failing() {
    let fixture = Fixture::committed("large");
    let line = "x".repeat(1023);
    let contents = std::iter::repeat_n(line.as_str(), 3 * 1024)
        .collect::<Vec<_>>()
        .join("\n");
    fixture.write("huge.txt", &contents);
    let (text, truncated) = diff(&fixture, Scope::Worktree, Some("huge.txt"), None);
    assert!(truncated);
    assert!(text.len() <= gent_git::MAX_DIFF_BYTES);
}

#[test]
fn file_names_stay_readable_whatever_the_user_configured() {
    let fixture = Fixture::committed("names");
    fixture.git(&["config", "diff.mnemonicPrefix", "true"]);
    fixture.write("caf\u{e9}.txt", "one\n");
    fixture.git(&["add", "."]);
    let (text, _) = diff(&fixture, Scope::Staged, None, None);
    assert!(text.contains("+++ b/caf\u{e9}.txt\n"), "{text}");
    fixture.git(&["config", "diff.noprefix", "true"]);
    let (text, _) = diff(&fixture, Scope::Staged, None, None);
    assert!(text.contains("+++ b/caf\u{e9}.txt\n"), "{text}");
}

#[test]
fn a_merge_commit_shows_what_it_brought_into_its_branch() {
    let fixture = Fixture::committed("merge");
    fixture.git(&["checkout", "--quiet", "-b", "side"]);
    fixture.write("side.txt", "from side\n");
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "--quiet", "-m", "side"]);
    fixture.git(&["checkout", "--quiet", "main"]);
    fixture.write("main.txt", "from main\n");
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "--quiet", "-m", "main"]);
    fixture.git(&["merge", "--quiet", "--no-ff", "-m", "merge", "side"]);
    let (text, _) = diff(&fixture, Scope::Commit, None, Some("HEAD"));
    assert!(text.contains("+from side"), "{text}");
    assert!(!text.contains("from main"), "{text}");
}

#[test]
fn history_pages_through_commits() {
    let fixture = Fixture::committed("history");
    for index in 0..4 {
        fixture.write("README.md", &format!("version {index}\n"));
        fixture.git(&["commit", "--quiet", "-am", &format!("commit {index}")]);
    }
    let WorkspaceGitResult::History { commits, has_more } = fixture.execute(Operation::History {
        revision: None,
        skip: 0,
        limit: 2,
    }) else {
        panic!("expected history");
    };
    assert!(has_more);
    assert_eq!(
        commits
            .iter()
            .map(|commit| commit.subject.as_str())
            .collect::<Vec<_>>(),
        vec!["commit 3", "commit 2"]
    );
    assert_eq!(commits[0].author_email, "gent@example.invalid");
    let WorkspaceGitResult::History { commits, has_more } = fixture.execute(Operation::History {
        revision: None,
        skip: 4,
        limit: 2,
    }) else {
        panic!("expected history");
    };
    assert!(!has_more);
    assert_eq!(commits[0].subject, "initial");
}
