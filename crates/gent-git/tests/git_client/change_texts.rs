use gent_git::{ChangeText, DescribedChange, MAX_CHANGE_BYTES, Repository, change_text};
use gent_types::WorkspaceGitErrorCode as Code;

use crate::support::Fixture;

fn read(fixture: &Fixture, change: DescribedChange<'_>) -> Result<ChangeText, Code> {
    let repository = Repository::require(&fixture.root).unwrap();
    change_text(&repository, change).map_err(|failure| failure.code)
}

#[test]
fn a_commit_text_covers_only_what_is_staged() {
    let fixture = Fixture::committed("staged text");
    assert_eq!(
        read(&fixture, DescribedChange::Staged),
        Err(Code::NothingToDescribe)
    );
    fixture.write("staged.txt", "staged line\n");
    fixture.git(&["add", "staged.txt"]);
    fixture.write("staged.txt", "staged line\nlater line\n");
    fixture.write("unstaged.txt", "unstaged line\n");
    let change = read(&fixture, DescribedChange::Staged).unwrap();
    assert_eq!(change.files, "A\tstaged.txt\n");
    assert!(change.diff.contains("+staged line"), "{}", change.diff);
    assert!(!change.diff.contains("later line") && !change.diff.contains("unstaged"));
    assert!(!change.partial && change.commits.is_empty());
}

#[test]
fn an_amended_commit_is_described_together_with_the_staged_changes() {
    let fixture = Fixture::committed("amend text");
    let first = read(&fixture, DescribedChange::LastCommitAndStaged).unwrap();
    assert!(first.files.starts_with("A\t"), "{}", first.files);
    fixture.write("last.txt", "of the last commit\n");
    fixture.git(&["add", "last.txt"]);
    fixture.git(&["commit", "--quiet", "-m", "last subject"]);
    fixture.write("next.txt", "staged now\n");
    fixture.git(&["add", "next.txt"]);
    let change = read(&fixture, DescribedChange::LastCommitAndStaged).unwrap();
    assert_eq!(change.files, "A\tlast.txt\nA\tnext.txt\n");
    assert!(change.commits.contains("last subject"));
}

#[test]
fn an_amended_commit_of_a_shallow_clone_never_counts_the_whole_project() {
    let fixture = Fixture::committed("shallow amend");
    fixture.write("last.txt", "of the last commit\n");
    fixture.git(&["add", "last.txt"]);
    fixture.git(&["commit", "--quiet", "-m", "last subject"]);
    let head = fixture.git(&["rev-parse", "HEAD"]);
    fixture.write(".git/shallow", &head);
    assert_eq!(
        read(&fixture, DescribedChange::LastCommitAndStaged),
        Err(Code::NothingToDescribe)
    );
    fixture.write("next.txt", "staged now\n");
    fixture.git(&["add", "next.txt"]);
    let change = read(&fixture, DescribedChange::LastCommitAndStaged).unwrap();
    assert_eq!(change.files, "A\tnext.txt\n");
    assert!(change.partial && change.commits.contains("last subject"));
}

#[test]
fn a_branch_is_described_by_its_own_commits_without_uncommitted_files() {
    let fixture = Fixture::committed("branch text");
    fixture.git(&["switch", "--quiet", "-c", "feature-x"]);
    assert_eq!(
        read(&fixture, DescribedChange::Branch { base: None }),
        Err(Code::NothingToDescribe)
    );
    fixture.write("feature.txt", "feature line\n");
    fixture.git(&["add", "feature.txt"]);
    fixture.git(&["commit", "--quiet", "-m", "add the feature"]);
    fixture.write("feature.txt", "feature line\nuncommitted line\n");
    let change = read(&fixture, DescribedChange::Branch { base: None }).unwrap();
    assert_eq!(change.commits, "add the feature\n");
    assert_eq!(change.files, "A\tfeature.txt\n");
    assert!(!change.diff.contains("uncommitted line"));
    assert_eq!(
        read(
            &fixture,
            DescribedChange::Branch {
                base: Some("absent")
            }
        ),
        Err(Code::NoBaseBranch)
    );
}

#[test]
fn a_large_change_is_cut_at_a_line_and_says_so() {
    let fixture = Fixture::committed("large text");
    fixture.write("large.txt", &"one whole line of text\n".repeat(8000));
    fixture.git(&["add", "large.txt"]);
    let change = read(&fixture, DescribedChange::Staged).unwrap();
    assert!(change.partial);
    assert!(change.diff.len() <= MAX_CHANGE_BYTES);
    assert!(change.diff.ends_with("+one whole line of text\n"));
    assert_eq!(change.files, "A\tlarge.txt\n");
}
