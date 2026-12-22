use gent_types::{WorkspaceGitErrorCode as Code, WorkspaceGitOperation as Operation};

use crate::links_support::{Outside, refused};
use crate::support::{Fixture, configure, run};

fn with_folder(name: &str) -> Fixture {
    let fixture = Fixture::committed(name);
    fixture.write("d/f.txt", "main\n");
    fixture.git(&["add", "d"]);
    fixture.git(&["commit", "--quiet", "-m", "folder"]);
    fixture
}

fn replace_with_link(fixture: &Fixture, outside: &mut Outside) {
    std::fs::remove_dir_all(fixture.path("d")).unwrap();
    outside.link_from(&fixture.path("d"));
}

#[test]
fn applying_or_popping_a_stash_into_a_folder_replaced_by_a_link_is_refused() {
    let fixture = with_folder("stash pop");
    fixture.write("d/f.txt", "stashed\n");
    fixture.execute(Operation::StashSave { message: None });
    let hash = fixture.git(&["rev-parse", "stash@{0}"]).trim().to_owned();
    let files = [("f.txt", "main\n")];
    let mut outside = Outside::new(&files);
    replace_with_link(&fixture, &mut outside);
    for operation in [
        Operation::StashPop {
            index: 0,
            hash: hash.clone(),
        },
        Operation::StashApply {
            index: 0,
            hash: hash.clone(),
        },
    ] {
        let failure = refused(&fixture, operation);
        assert_eq!(failure.code, Code::LinkInPath, "{}", failure.message);
        outside.assert_untouched(&files);
    }
}

#[test]
fn pull_refuses_to_write_through_a_link_and_works_beside_an_ignored_one() {
    let fixture = with_folder("pull");
    let parent = fixture.root.parent().unwrap().to_path_buf();
    run(
        &parent,
        &[
            "init",
            "--quiet",
            "--bare",
            "--initial-branch=main",
            "remote.git",
        ],
    );
    let remote = parent.join("remote.git");
    fixture.git(&["remote", "add", "origin", remote.to_str().unwrap()]);
    fixture.git(&["push", "--quiet", "-u", "origin", "main"]);
    run(
        &parent,
        &["clone", "--quiet", remote.to_str().unwrap(), "other"],
    );
    let other = parent.join("other");
    configure(&other);
    std::fs::write(other.join("d").join("f.txt"), "remote\n").unwrap();
    std::fs::write(other.join(".gitignore"), "node_modules\n").unwrap();
    run(&other, &["add", "."]);
    run(&other, &["commit", "--quiet", "-m", "remote"]);
    run(&other, &["push", "--quiet"]);
    fixture.execute(Operation::Fetch);

    let files = [("f.txt", "main\n")];
    let mut outside = Outside::new(&files);
    replace_with_link(&fixture, &mut outside);
    let failure = refused(&fixture, Operation::Pull);
    assert_eq!(failure.code, Code::LinkInPath, "{}", failure.message);
    outside.assert_untouched(&files);

    outside.forget(&fixture.path("d"));
    fixture.git(&["checkout", "--", "d"]);
    let modules = [("pkg/index.js", "module\n")];
    let mut ignored = Outside::new(&modules);
    ignored.link_from(&fixture.path("node_modules"));
    fixture.execute(Operation::Pull);
    assert_eq!(
        std::fs::read_to_string(fixture.path("d/f.txt")).unwrap(),
        "remote\n"
    );
    ignored.assert_untouched(&modules);
}
