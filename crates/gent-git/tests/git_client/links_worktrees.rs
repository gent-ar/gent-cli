use std::path::{Path, PathBuf};

use gent_types::{
    WorkspaceGitErrorCode as Code, WorkspaceGitOperation as Operation, WorkspaceGitResult,
};

use crate::links_support::{Outside, refused};
use crate::support::{Fixture, run};

const MODULES: [(&str, &str); 2] = [
    ("pkg/index.js", "module\n"),
    ("pkg/deep/data.bin", "data\n"),
];

fn worktree(fixture: &Fixture, branch: &str, ignore: bool) -> PathBuf {
    if ignore {
        fixture.write(".gitignore", "node_modules\n");
        fixture.git(&["add", ".gitignore"]);
        fixture.git(&["commit", "--quiet", "-m", "ignore"]);
    }
    let WorkspaceGitResult::WorktreeAdded { path, .. } = fixture.execute(Operation::AddWorktree {
        branch: branch.into(),
        start_point: None,
    }) else {
        panic!("expected an added worktree");
    };
    PathBuf::from(path)
}

fn remove(path: &Path, force: bool) -> Operation {
    Operation::RemoveWorktree {
        path: path.display().to_string(),
        force,
    }
}

fn registered(fixture: &Fixture) -> usize {
    let WorkspaceGitResult::Worktrees { worktrees } = fixture.execute(Operation::Worktrees) else {
        panic!("expected worktrees");
    };
    worktrees.len()
}

#[test]
fn forced_removal_deletes_a_link_inside_the_worktree_as_a_link() {
    let fixture = Fixture::committed("forced");
    let tree = worktree(&fixture, "forced", true);
    let mut outside = Outside::new(&MODULES);
    outside.link_from(&tree.join("node_modules"));
    std::fs::write(tree.join("dirty.txt"), "dirty\n").unwrap();
    fixture.execute(remove(&tree, true));
    assert!(!tree.exists());
    assert_eq!(registered(&fixture), 1);
    outside.assert_untouched(&MODULES);
}

#[test]
fn unforced_removal_of_a_clean_worktree_with_an_ignored_link_keeps_the_link_target() {
    let fixture = Fixture::committed("unforced");
    let tree = worktree(&fixture, "unforced", true);
    let mut outside = Outside::new(&MODULES);
    outside.link_from(&tree.join("node_modules"));
    fixture.execute(remove(&tree, false));
    assert!(!tree.exists());
    assert_eq!(registered(&fixture), 1);
    outside.assert_untouched(&MODULES);
}

#[test]
fn unforced_removal_still_refuses_a_dirty_worktree_and_a_link_two_levels_down_survives_force() {
    let fixture = Fixture::committed("dirty");
    let tree = worktree(&fixture, "dirty", false);
    let mut outside = Outside::new(&MODULES);
    outside.link_from(&tree.join("packages").join("app").join("node_modules"));
    let failure = refused(&fixture, remove(&tree, false));
    assert_eq!(failure.code, Code::WorktreeDirty, "{}", failure.message);
    assert!(tree.join("packages").is_dir());
    fixture.execute(remove(&tree, true));
    assert!(!tree.exists());
    outside.assert_untouched(&MODULES);
}

#[test]
fn a_locked_worktree_is_refused_even_when_forced() {
    let fixture = Fixture::committed("locked");
    let tree = worktree(&fixture, "locked", false);
    run(&fixture.root, &["worktree", "lock", tree.to_str().unwrap()]);
    let failure = refused(&fixture, remove(&tree, true));
    assert_eq!(failure.code, Code::InvalidRequest, "{}", failure.message);
    assert!(tree.join("README.md").is_file());
    run(
        &fixture.root,
        &["worktree", "unlock", tree.to_str().unwrap()],
    );
    fixture.execute(remove(&tree, false));
    assert!(!tree.exists());
}
