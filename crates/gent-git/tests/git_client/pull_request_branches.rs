use gent_git::{PullRequestBranch, Repository, pull_request_branch};
use gent_types::WorkspaceGitErrorCode as Code;

use crate::support::Fixture;

fn read(fixture: &Fixture, base: Option<&str>) -> Result<PullRequestBranch, Code> {
    let repository = Repository::require(&fixture.root).unwrap();
    pull_request_branch(&repository, base).map_err(|failure| failure.code)
}

fn feature() -> Fixture {
    let fixture = Fixture::committed("pull request");
    fixture.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/base/repo.git",
    ]);
    fixture.git(&["update-ref", "refs/remotes/origin/main", "main"]);
    fixture.git(&["switch", "--quiet", "-c", "feature-x"]);
    commit(&fixture, "one");
    commit(&fixture, "two");
    fixture
}

fn commit(fixture: &Fixture, name: &str) {
    fixture.write(name, name);
    fixture.git(&["add", name]);
    fixture.git(&["commit", "--quiet", "-m", name]);
}

#[test]
fn commits_count_as_unpushed_until_the_remote_branch_has_them() {
    let fixture = feature();
    let branch = read(&fixture, None).unwrap();
    assert_eq!(
        (branch.base.as_str(), branch.head.as_str()),
        ("main", "feature-x")
    );
    assert_eq!((branch.unpushed, branch.is_pushed), (2, false));
    assert_eq!(
        branch.head_commit,
        fixture.git(&["rev-parse", "HEAD"]).trim()
    );
    fixture.git(&["update-ref", "refs/remotes/origin/feature-x", "HEAD~1"]);
    let branch = read(&fixture, Some("origin/main")).unwrap();
    assert_eq!(branch.base, "main");
    assert_eq!((branch.unpushed, branch.is_pushed), (1, false));
    fixture.git(&["update-ref", "refs/remotes/origin/feature-x", "HEAD"]);
    let branch = read(&fixture, None).unwrap();
    assert_eq!((branch.unpushed, branch.is_pushed), (0, true));
    fixture.git(&["reset", "--quiet", "--hard", "HEAD~1"]);
    let behind = read(&fixture, None).unwrap();
    assert_eq!((behind.unpushed, behind.is_pushed), (0, false));
}

#[test]
fn a_branch_published_to_a_fork_keeps_the_name_it_has_there() {
    let fixture = feature();
    fixture.git(&["remote", "add", "fork", "https://github.com/me/repo.git"]);
    fixture.git(&["update-ref", "refs/remotes/fork/renamed", "HEAD"]);
    fixture.git(&["branch", "--quiet", "--set-upstream-to=fork/renamed"]);
    let branch = read(&fixture, None).unwrap();
    assert_eq!(branch.head, "renamed");
    assert_eq!(branch.base_remote_url, "https://github.com/base/repo.git");
    assert_eq!(branch.head_remote_url, "https://github.com/me/repo.git");
    assert!(branch.is_pushed);
}

#[test]
fn the_clone_of_a_fork_proposes_to_its_parent_unless_another_base_is_chosen() {
    let fixture = feature();
    fixture.git(&[
        "remote",
        "add",
        "upstream",
        "https://github.com/parent/repo.git",
    ]);
    fixture.git(&["update-ref", "refs/remotes/upstream/main", "main"]);
    fixture.git(&["update-ref", "refs/remotes/upstream/team/next", "main"]);
    fixture.git(&["update-ref", "refs/remotes/origin/feature-x", "HEAD"]);
    for (chosen, base, owner) in [
        (None, "main", "parent"),
        (Some("main"), "main", "parent"),
        (Some("upstream/team/next"), "team/next", "parent"),
        (Some("origin/main"), "main", "base"),
    ] {
        let branch = read(&fixture, chosen).unwrap();
        assert_eq!(branch.base, base);
        assert_eq!(
            branch.base_remote_url,
            format!("https://github.com/{owner}/repo.git")
        );
        assert_eq!(branch.head_remote_url, "https://github.com/base/repo.git");
        assert!(branch.is_pushed);
    }
}

#[test]
fn a_branch_that_only_tracks_its_base_is_not_mistaken_for_the_base() {
    let fixture = feature();
    fixture.git(&["branch", "--quiet", "--set-upstream-to=origin/main"]);
    let branch = read(&fixture, None).unwrap();
    assert_eq!((branch.head.as_str(), branch.unpushed), ("feature-x", 2));
}

#[test]
fn a_pull_request_needs_a_branch_a_base_and_a_remote() {
    let fixture = Fixture::committed("not ready");
    assert_eq!(read(&fixture, None), Err(Code::NoBaseBranch));
    fixture.git(&["switch", "--quiet", "-c", "topic"]);
    assert_eq!(read(&fixture, None), Err(Code::NoRemote));
    fixture.git(&["switch", "--quiet", "--detach"]);
    assert_eq!(read(&fixture, None), Err(Code::InvalidRequest));
}
