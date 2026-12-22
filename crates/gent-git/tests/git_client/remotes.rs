use gent_types::{WorkspaceGitErrorCode as Code, WorkspaceGitOperation as Operation};

use crate::support::{Fixture, applied_status, configure, run, status_at};

fn bare_remote(fixture: &Fixture) -> std::path::PathBuf {
    let remote = fixture.root.parent().unwrap().join("remote.git");
    run(
        fixture.root.parent().unwrap(),
        &[
            "init",
            "--quiet",
            "--bare",
            "--initial-branch=main",
            "remote.git",
        ],
    );
    fixture.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    remote
}

#[test]
fn a_branch_without_upstream_publishes_and_then_tracks_it() {
    let fixture = Fixture::committed("publisher");
    assert_eq!(
        gent_git::execute(&fixture.root, &Operation::Push)
            .unwrap_err()
            .code,
        Code::NoRemote
    );
    bare_remote(&fixture);
    let status = applied_status(fixture.execute(Operation::Push));
    assert_eq!(status.upstream.as_deref(), Some("origin/main"));
    assert_eq!((status.ahead, status.behind), (0, 0));
    fixture.write("README.md", "second\n");
    fixture.execute(Operation::StageAll);
    let status = applied_status(fixture.execute(Operation::Commit {
        message: "second".into(),
        amend: false,
    }));
    assert_eq!(status.ahead, 1);
    let status = applied_status(fixture.execute(Operation::Push));
    assert_eq!(status.ahead, 0);
}

#[test]
fn a_rejected_push_is_typed_and_pull_then_push_succeeds() {
    let fixture = Fixture::committed("first clone");
    let remote = bare_remote(&fixture);
    fixture.execute(Operation::Push);
    let parent = fixture.root.parent().unwrap();
    run(
        parent,
        &["clone", "--quiet", remote.to_str().unwrap(), "second clone"],
    );
    let second = parent.join("second clone");
    configure(&second);
    std::fs::write(second.join("other.txt"), "other\n").unwrap();
    run(&second, &["add", "other.txt"]);
    run(&second, &["commit", "--quiet", "-m", "other"]);
    run(&second, &["push", "--quiet"]);
    fixture.write("mine.txt", "mine\n");
    fixture.execute(Operation::StageAll);
    fixture.execute(Operation::Commit {
        message: "mine".into(),
        amend: false,
    });
    let rejected = gent_git::execute(&fixture.root, &Operation::Push).unwrap_err();
    assert_eq!(rejected.code, Code::PushRejected, "{}", rejected.message);
    fixture.execute(Operation::Fetch);
    assert_eq!(fixture.status().behind, 1);
    fixture.git(&["config", "pull.rebase", "false"]);
    let status = applied_status(fixture.execute(Operation::Pull));
    assert_eq!(status.behind, 0);
    let status = applied_status(fixture.execute(Operation::Push));
    assert_eq!((status.ahead, status.behind), (0, 0));
    run(&second, &["pull", "--quiet"]);
    assert!(second.join("mine.txt").exists());
    assert_eq!(status_at(&second).behind, 0);
}
