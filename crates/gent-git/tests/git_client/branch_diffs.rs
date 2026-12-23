use gent_types::{
    WorkspaceGitDiffScope as Scope, WorkspaceGitErrorCode as Code,
    WorkspaceGitOperation as Operation, WorkspaceGitResult,
};

use crate::support::{Fixture, configure, run};

fn operation(base: Option<&str>, include_uncommitted: bool) -> Operation {
    Operation::Diff {
        scope: Scope::Branch,
        path: None,
        commit: None,
        base: base.map(str::to_owned),
        include_uncommitted,
    }
}

fn compare(fixture: &Fixture, base: Option<&str>, uncommitted: bool) -> (String, String, String) {
    match fixture.execute(operation(base, uncommitted)) {
        WorkspaceGitResult::BranchDiff {
            base,
            merge_base,
            text,
            truncated: false,
        } => (base, merge_base, text),
        other => panic!("expected a branch diff, got {other:?}"),
    }
}

fn refused(fixture: &Fixture, base: Option<&str>) -> Code {
    gent_git::execute(&fixture.root, &operation(base, true))
        .unwrap_err()
        .code
}

fn feature() -> (Fixture, String) {
    let fixture = Fixture::committed("branch diff");
    let split = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fixture.git(&["switch", "--quiet", "-c", "feature-x"]);
    fixture.write("feature.txt", "committed line\n");
    fixture.git(&["add", "feature.txt"]);
    fixture.git(&["commit", "--quiet", "-m", "feature"]);
    fixture.git(&["switch", "--quiet", "main"]);
    fixture.write("main-only.txt", "main line\n");
    fixture.git(&["add", "main-only.txt"]);
    fixture.git(&["commit", "--quiet", "-m", "main moved"]);
    fixture.git(&["switch", "--quiet", "feature-x"]);
    (fixture, split)
}

#[test]
fn a_branch_is_compared_from_the_point_where_it_split() {
    let (fixture, split) = feature();
    fixture.write("README.md", "hello\nedited\n");
    fixture.write("new file.txt", "untracked line\n");
    let (base, merge_base, text) = compare(&fixture, None, true);
    assert_eq!((base.as_str(), merge_base), ("main", split));
    for line in ["+committed line", "+edited", "+untracked line"] {
        assert!(text.contains(line), "{text}");
    }
    assert!(!text.contains("main line"), "{text}");
    let (_, _, committed) = compare(&fixture, Some("main"), false);
    assert!(committed.contains("+committed line"), "{committed}");
    assert!(
        !committed.contains("edited") && !committed.contains("untracked line"),
        "{committed}"
    );
}

#[test]
fn reading_a_branch_diff_changes_nothing_in_the_repository() {
    let (fixture, _) = feature();
    fixture.write("README.md", "hello\nstaged\n");
    fixture.git(&["add", "README.md"]);
    fixture.write("README.md", "hello\nstaged\nworktree\n");
    fixture.write("feature.txt", "committed line\n");
    fixture.write("new.txt", "untracked\n");
    let index = fixture.path(".git/index");
    let before = (
        std::fs::read(&index).unwrap(),
        fixture.git(&["for-each-ref"]),
        fixture.git(&["symbolic-ref", "HEAD"]),
    );
    compare(&fixture, None, true);
    compare(&fixture, None, false);
    assert_eq!(std::fs::read(&index).unwrap(), before.0);
    assert_eq!(fixture.git(&["for-each-ref"]), before.1);
    assert_eq!(fixture.git(&["symbolic-ref", "HEAD"]), before.2);
    assert_eq!(
        std::fs::read_to_string(fixture.path("README.md")).unwrap(),
        "hello\nstaged\nworktree\n"
    );
}

#[test]
fn the_base_is_the_default_branch_of_the_remote_before_main_and_master() {
    let upstream = Fixture::committed("upstream");
    upstream.git(&["branch", "-m", "trunk"]);
    let clones = tempfile::tempdir().unwrap();
    let source = upstream.root.display().to_string();
    run(
        clones.path(),
        &["clone", "--quiet", "--origin", "company", &source, "clone"],
    );
    let root = clones.path().join("clone");
    configure(&root);
    run(&root, &["branch", "main"]);
    run(&root, &["switch", "--quiet", "-c", "feature-x"]);
    run(&root, &["branch", "--quiet", "-D", "trunk"]);
    let WorkspaceGitResult::BranchDiff { base, .. } =
        gent_git::execute(&root, &operation(None, true)).unwrap()
    else {
        panic!("expected a branch diff");
    };
    assert_eq!(base, "trunk");
    run(&root, &["remote", "set-head", "company", "--delete"]);
    let WorkspaceGitResult::BranchDiff { base, .. } =
        gent_git::execute(&root, &operation(None, true)).unwrap()
    else {
        panic!("expected a branch diff");
    };
    assert_eq!(base, "main");
    assert!(matches!(
        gent_git::execute(&root, &operation(Some("company/trunk"), true)).unwrap(),
        WorkspaceGitResult::BranchDiff { base, .. } if base == "company/trunk"
    ));
}

#[test]
fn a_stale_local_base_never_adds_the_commits_of_others() {
    let (fixture, _) = feature();
    fixture.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    fixture.git(&["remote", "add", "origin", "https://example.invalid/x.git"]);
    fixture.git(&["branch", "--force", "main", "main~1"]);
    fixture.git(&["merge", "--quiet", "--no-edit", "origin/main"]);
    let (_, merge_base, text) = compare(&fixture, None, false);
    assert_eq!(
        merge_base,
        fixture.git(&["rev-parse", "origin/main"]).trim()
    );
    assert!(!text.contains("main line"), "{text}");
}

#[test]
fn without_another_branch_to_compare_with_the_client_is_asked_for_one() {
    let fixture = Fixture::committed("on the base");
    assert_eq!(refused(&fixture, None), Code::NoBaseBranch);
    assert_eq!(refused(&fixture, Some("main")), Code::NoBaseBranch);
    fixture.git(&["switch", "--quiet", "-c", "topic"]);
    for hostile in [
        "missing",
        "--output=x",
        "../HEAD",
        "main\n",
        "",
        "main:README.md",
    ] {
        assert_eq!(
            refused(&fixture, Some(hostile)),
            Code::NoBaseBranch,
            "{hostile}"
        );
    }
    assert!(!fixture.path("x").exists());
    fixture.git(&["switch", "--quiet", "--orphan", "alone"]);
    assert_eq!(refused(&fixture, None), Code::NoBaseBranch);
    let empty = Fixture::empty("empty");
    assert_eq!(refused(&empty, None), Code::NoBaseBranch);
}
