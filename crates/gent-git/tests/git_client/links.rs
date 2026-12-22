use gent_types::{WorkspaceGitErrorCode as Code, WorkspaceGitOperation as Operation};

use crate::links_support::{Outside, refused, tracked};
use crate::support::Fixture;

const SECRET: [(&str, &str); 1] = [("secret.txt", "secret\n")];

fn paths(paths: &[&str]) -> Vec<String> {
    paths.iter().map(|path| (*path).to_owned()).collect()
}

fn assert_link_refusal(failure: &gent_types::WorkspaceGitFailure, link: &str) {
    assert_eq!(failure.code, Code::LinkInPath, "{}", failure.message);
    assert!(failure.message.contains(link), "{}", failure.message);
}

#[test]
fn discarding_an_untracked_file_behind_a_link_is_refused_before_anything_in_the_batch_changes() {
    let fixture = Fixture::committed("discard untracked");
    let mut outside = Outside::new(&SECRET);
    outside.link_from(&fixture.path("link"));
    fixture.write("README.md", "changed\n");
    let failure = refused(
        &fixture,
        Operation::Discard {
            paths: paths(&["README.md", "link/secret.txt"]),
        },
    );
    assert_link_refusal(&failure, "link");
    assert_eq!(
        std::fs::read_to_string(fixture.path("README.md")).unwrap(),
        "changed\n"
    );
    outside.assert_untouched(&SECRET);
}

#[test]
fn discarding_a_tracked_file_two_levels_below_a_link_is_refused() {
    let fixture = Fixture::committed("discard tracked");
    fixture.write("a/b/c/f.txt", "tracked\n");
    fixture.git(&["add", "a"]);
    fixture.git(&["commit", "--quiet", "-m", "nested"]);
    std::fs::remove_dir_all(fixture.path("a/b")).unwrap();
    let files = [("c/f.txt", "outside\n")];
    let mut outside = Outside::new(&files);
    outside.link_from(&fixture.path("a/b"));
    let failure = refused(
        &fixture,
        Operation::Discard {
            paths: paths(&["a/b/c/f.txt"]),
        },
    );
    assert_link_refusal(&failure, "a/b");
    outside.assert_untouched(&files);
}

#[test]
fn discarding_a_link_itself_removes_only_the_link_and_restores_tracked_files_in_its_place() {
    let fixture = Fixture::committed("discard link");
    fixture.write("d/f.txt", "tracked\n");
    fixture.git(&["add", "d"]);
    fixture.git(&["commit", "--quiet", "-m", "folder"]);
    std::fs::remove_dir_all(fixture.path("d")).unwrap();
    let files = [("f.txt", "outside\n"), ("secret.txt", "secret\n")];
    let mut outside = Outside::new(&files);
    outside.link_from(&fixture.path("d"));
    outside.link_from(&fixture.path("link"));
    fixture.execute(Operation::Discard {
        paths: paths(&["link", "d"]),
    });
    assert!(!fixture.path("link").exists());
    assert!(!gent_git::is_link(&fixture.path("d")));
    assert_eq!(
        std::fs::read_to_string(fixture.path("d/f.txt")).unwrap(),
        "tracked\n"
    );
    outside.assert_untouched(&files);
}

#[test]
fn staging_never_records_files_reached_through_a_link() {
    let fixture = Fixture::committed("stage");
    let mut outside = Outside::new(&SECRET);
    outside.link_from(&fixture.path("link"));
    fixture.write("new.txt", "new\n");
    let failure = refused(
        &fixture,
        Operation::Stage {
            paths: paths(&["link/secret.txt"]),
        },
    );
    assert_link_refusal(&failure, "link");
    fixture.execute(Operation::StageAll);
    let index = tracked(&fixture);
    assert!(index.contains("new.txt"), "{index}");
    assert!(!index.contains("secret"), "{index}");
    outside.assert_untouched(&SECRET);
}

#[test]
fn stashing_untracked_work_leaves_files_behind_a_link_alone() {
    let fixture = Fixture::committed("stash");
    let mut outside = Outside::new(&SECRET);
    outside.link_from(&fixture.path("link"));
    fixture.write("README.md", "changed\n");
    fixture.write("scratch.txt", "scratch\n");
    fixture.execute(Operation::StashSave { message: None });
    outside.assert_untouched(&SECRET);
    assert!(!fixture.path("scratch.txt").exists());
    let hash = fixture.git(&["rev-parse", "stash@{0}"]).trim().to_owned();
    fixture.execute(Operation::StashPop { index: 0, hash });
    assert_eq!(
        std::fs::read_to_string(fixture.path("scratch.txt")).unwrap(),
        "scratch\n"
    );
    outside.assert_untouched(&SECRET);
}

#[test]
fn an_ignored_link_such_as_node_modules_does_not_get_in_the_way() {
    let fixture = Fixture::committed("ignored link");
    fixture.write(".gitignore", "node_modules\n");
    fixture.git(&["add", ".gitignore"]);
    fixture.git(&["commit", "--quiet", "-m", "ignore"]);
    let files = [("pkg/index.js", "module\n")];
    let mut outside = Outside::new(&files);
    outside.link_from(&fixture.path("node_modules"));
    assert!(fixture.status().files.is_empty());
    fixture.write("new.txt", "new\n");
    fixture.execute(Operation::StageAll);
    fixture.execute(Operation::Commit {
        message: "new".into(),
        amend: false,
    });
    fixture.execute(Operation::CreateBranch {
        name: "other".into(),
        start_point: None,
        checkout: true,
    });
    fixture.write("README.md", "other\n");
    fixture.execute(Operation::StageAll);
    fixture.execute(Operation::Commit {
        message: "other".into(),
        amend: false,
    });
    fixture.execute(Operation::CheckoutBranch {
        branch: "main".into(),
    });
    fixture.execute(Operation::Merge {
        branch: "other".into(),
    });
    fixture.write("scratch.txt", "scratch\n");
    fixture.execute(Operation::StashSave { message: None });
    fixture.write("loose.txt", "loose\n");
    fixture.execute(Operation::Discard {
        paths: paths(&["loose.txt"]),
    });
    assert!(gent_git::is_link(&fixture.path("node_modules")));
    outside.assert_untouched(&files);
}

#[test]
fn checkout_merge_and_cherry_pick_refuse_to_write_through_a_tracked_folder_replaced_by_a_link() {
    let fixture = Fixture::committed("switch");
    fixture.write("d/f.txt", "main\n");
    fixture.git(&["add", "d"]);
    fixture.git(&["commit", "--quiet", "-m", "folder"]);
    fixture.git(&["switch", "--quiet", "-c", "other"]);
    fixture.write("d/f.txt", "other\n");
    fixture.git(&["commit", "--quiet", "-am", "change"]);
    let commit = fixture.git(&["rev-parse", "HEAD"]).trim().to_owned();
    fixture.git(&["switch", "--quiet", "main"]);
    std::fs::remove_dir_all(fixture.path("d")).unwrap();
    let files = [("f.txt", "main\n")];
    let mut outside = Outside::new(&files);
    outside.link_from(&fixture.path("d"));
    for operation in [
        Operation::CheckoutBranch {
            branch: "other".into(),
        },
        Operation::CheckoutCommit {
            commit: commit.clone(),
        },
        Operation::Merge {
            branch: "other".into(),
        },
        Operation::CherryPick {
            commit: commit.clone(),
        },
    ] {
        assert_link_refusal(&refused(&fixture, operation), "d");
        outside.assert_untouched(&files);
    }
}

#[test]
fn checkout_refuses_to_create_files_of_the_target_inside_an_untracked_link() {
    let fixture = Fixture::committed("target");
    fixture.git(&["switch", "--quiet", "-c", "vendored"]);
    fixture.write("vendor/x.txt", "vendored\n");
    fixture.git(&["add", "vendor"]);
    fixture.git(&["commit", "--quiet", "-m", "vendor"]);
    fixture.git(&["switch", "--quiet", "main"]);
    let mut outside = Outside::new(&SECRET);
    outside.link_from(&fixture.path("vendor"));
    let failure = refused(
        &fixture,
        Operation::CheckoutBranch {
            branch: "vendored".into(),
        },
    );
    assert_link_refusal(&failure, "vendor");
    outside.assert_untouched(&SECRET);
}
