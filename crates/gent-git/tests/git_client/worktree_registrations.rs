use std::path::{Path, PathBuf};

use gent_types::{
    WorkspaceGitErrorCode as Code, WorkspaceGitOperation as Operation, WorkspaceGitResult,
};

use crate::support::{Fixture, run, status_at};

fn add(fixture: &Fixture, branch: &str) -> PathBuf {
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

fn registered(fixture: &Fixture) -> Vec<String> {
    let WorkspaceGitResult::Worktrees { worktrees } = fixture.execute(Operation::Worktrees) else {
        panic!("expected worktrees");
    };
    worktrees
        .into_iter()
        .map(|worktree| worktree.path)
        .collect()
}

#[test]
fn a_worktree_whose_folder_is_away_survives_other_removals_and_additions_and_works_when_back() {
    let fixture = Fixture::committed("away");
    let away = add(&fixture, "away");
    let other = add(&fixture, "other");
    let parked = fixture.root.parent().unwrap().join("parked");
    std::fs::rename(&away, &parked).unwrap();
    fixture.execute(remove(&other, true));
    add(&fixture, "third");
    assert!(registered(&fixture).contains(&away.display().to_string()));
    std::fs::rename(&parked, &away).unwrap();
    assert_eq!(status_at(&away).branch.as_deref(), Some("away"));
}

#[test]
fn adding_over_a_missing_folder_reuses_only_that_registration_and_names_a_missing_holder() {
    let fixture = Fixture::committed("stale");
    let stale = add(&fixture, "stale");
    std::fs::remove_dir_all(&stale).unwrap();
    assert_eq!(add(&fixture, "stale"), stale);
    assert!(stale.join("README.md").is_file());

    let elsewhere = fixture.root.parent().unwrap().join("elsewhere");
    run(
        &fixture.root,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "held",
            elsewhere.to_str().unwrap(),
        ],
    );
    let parked = fixture.root.parent().unwrap().join("parked-held");
    std::fs::rename(&elsewhere, &parked).unwrap();
    let failure = gent_git::execute(
        &fixture.root,
        &Operation::AddWorktree {
            branch: "held".into(),
            start_point: None,
        },
    )
    .unwrap_err();
    assert_eq!(failure.code, Code::WorktreeExists, "{}", failure.message);
    assert!(failure.message.contains("elsewhere"), "{}", failure.message);
    std::fs::rename(&parked, &elsewhere).unwrap();
    assert_eq!(status_at(&elsewhere).branch.as_deref(), Some("held"));
}

#[test]
fn a_worktree_with_an_initialized_submodule_needs_force() {
    let library = Fixture::committed("library");
    let fixture = Fixture::committed("super");
    run(
        &fixture.root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            library.root.to_str().unwrap(),
            "lib",
        ],
    );
    fixture.git(&["commit", "--quiet", "-m", "submodule"]);
    let tree = add(&fixture, "with-submodule");
    run(
        &tree,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
            "--quiet",
        ],
    );
    let git_dir = run(&tree, &["rev-parse", "--absolute-git-dir"]);
    assert!(
        Path::new(git_dir.trim())
            .join("modules")
            .join("lib")
            .is_dir()
    );
    let failure = gent_git::execute(&fixture.root, &remove(&tree, false)).unwrap_err();
    assert_eq!(failure.code, Code::WorktreeDirty, "{}", failure.message);
    assert!(failure.message.contains("lib"), "{}", failure.message);
    assert!(tree.join("lib").join("README.md").is_file());
    fixture.execute(remove(&tree, true));
    assert!(!tree.exists());
    assert_eq!(registered(&fixture).len(), 1);
}

#[cfg(windows)]
#[test]
fn a_removal_stopped_by_a_file_in_use_keeps_the_registration_and_a_retry_finishes() {
    use std::os::windows::fs::OpenOptionsExt;

    let fixture = Fixture::committed("busy");
    let tree = add(&fixture, "busy");
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(tree.join("README.md"))
        .unwrap();
    let failure = gent_git::execute(&fixture.root, &remove(&tree, true)).unwrap_err();
    assert!(
        failure.message.contains("partly deleted"),
        "{}",
        failure.message
    );
    assert!(registered(&fixture).contains(&tree.display().to_string()));
    drop(held);
    fixture.execute(remove(&tree, true));
    assert!(!tree.exists());
    assert_eq!(registered(&fixture).len(), 1);
}
