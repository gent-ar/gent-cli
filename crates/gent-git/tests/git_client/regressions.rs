use std::path::Path;

use gent_types::{
    WorkspaceGitErrorCode, WorkspaceGitOperation as Operation, WorkspaceGitResult,
    WorkspaceGitSequence,
};

use crate::support::{Fixture, applied_status, configure, run};

fn paths(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn discarding_an_intent_to_add_file_removes_it_like_a_new_file_and_never_truncates_it() {
    let fixture = Fixture::committed("intent to add");
    fixture.write("planned.txt", "content that exists only here\n");
    fixture.git(&["add", "--intent-to-add", "planned.txt"]);
    assert_eq!(fixture.file("planned.txt"), Some((' ', 'A')));
    let status = applied_status(fixture.execute(Operation::Discard {
        paths: paths(&["planned.txt"]),
    }));
    assert!(!fixture.path("planned.txt").exists());
    assert!(status.files.iter().all(|file| file.path != "planned.txt"));
    fixture.write("kept.txt", "kept\n");
    fixture.git(&["add", "--intent-to-add", "kept.txt"]);
    fixture.execute(Operation::Unstage {
        paths: paths(&["kept.txt"]),
    });
    assert_eq!(
        std::fs::read_to_string(fixture.path("kept.txt")).unwrap(),
        "kept\n"
    );
    assert_eq!(fixture.file("kept.txt"), Some(('?', '?')));
}

#[test]
fn unstaging_everything_during_a_merge_keeps_the_merge_in_progress() {
    let fixture = Fixture::committed("merge unstage");
    fixture.git(&["switch", "--quiet", "-c", "side"]);
    fixture.write("README.md", "side\n");
    fixture.git(&["commit", "--quiet", "-am", "side"]);
    fixture.git(&["switch", "--quiet", "main"]);
    fixture.write("README.md", "main\n");
    fixture.write("other.txt", "other\n");
    fixture.git(&["add", "--all"]);
    fixture.git(&["commit", "--quiet", "-m", "main"]);
    let conflict = gent_git::execute(
        &fixture.root,
        &Operation::Merge {
            branch: "side".into(),
        },
    )
    .unwrap_err();
    assert_eq!(conflict.code, WorkspaceGitErrorCode::Conflict);
    fixture.write("README.md", "resolved\n");
    fixture.git(&["add", "README.md"]);
    let status = applied_status(fixture.execute(Operation::UnstageAll));
    assert_eq!(status.operation, Some(WorkspaceGitSequence::Merge));
    assert!(fixture.root.join(".git").join("MERGE_HEAD").exists());
    let status = applied_status(fixture.execute(Operation::Unstage {
        paths: paths(&["README.md"]),
    }));
    assert_eq!(status.operation, Some(WorkspaceGitSequence::Merge));
}

#[test]
fn the_full_head_message_with_body_and_trailers_is_readable_for_amend() {
    let fixture = Fixture::committed("message");
    fixture.write("a.txt", "a\n");
    fixture.git(&["add", "a.txt"]);
    let message = "Subject line\n\nBody paragraph\nwith two lines.\n\nSigned-off-by: Gent Test <gent@example.invalid>";
    fixture.execute(Operation::Commit {
        message: message.into(),
        amend: false,
    });
    let WorkspaceGitResult::CommitMessage { message: read } =
        fixture.execute(Operation::CommitMessage { revision: None })
    else {
        panic!("the message was not returned")
    };
    assert_eq!(read, message);
    let unborn = Fixture::empty("message unborn");
    let failure =
        gent_git::execute(&unborn.root, &Operation::CommitMessage { revision: None }).unwrap_err();
    assert_eq!(failure.code, WorkspaceGitErrorCode::InvalidRequest);
}

#[test]
fn unstaging_a_partly_staged_file_works_before_the_first_commit() {
    let fixture = Fixture::empty("unborn partial");
    fixture.write("a.txt", "staged\n");
    fixture.git(&["add", "a.txt"]);
    fixture.write("a.txt", "edited after staging\n");
    let status = applied_status(fixture.execute(Operation::Unstage {
        paths: paths(&["a.txt"]),
    }));
    assert_eq!(status.files[0].index_status, '?');
    assert_eq!(
        std::fs::read_to_string(fixture.path("a.txt")).unwrap(),
        "edited after staging\n"
    );
    fixture.git(&["add", "a.txt"]);
    fixture.write("a.txt", "edited again\n");
    let status = applied_status(fixture.execute(Operation::UnstageAll));
    assert_eq!(status.files[0].index_status, '?');
}

#[test]
fn a_worktree_whose_folder_was_deleted_is_pruned_and_created_again() {
    let fixture = Fixture::committed("pruned");
    let WorkspaceGitResult::WorktreeAdded { path, .. } = fixture.execute(Operation::AddWorktree {
        branch: "feature".into(),
        start_point: None,
    }) else {
        panic!("no worktree")
    };
    std::fs::remove_dir_all(&path).unwrap();
    let WorkspaceGitResult::WorktreeAdded { path: again, .. } =
        fixture.execute(Operation::AddWorktree {
            branch: "feature".into(),
            start_point: None,
        })
    else {
        panic!("no worktree")
    };
    assert_eq!(again, path);
    assert!(Path::new(&again).join("README.md").is_file());
}

#[test]
fn worktrees_of_a_submodule_and_of_a_separate_git_dir_repository_sit_beside_their_checkout() {
    let fixture = Fixture::committed("lib");
    let parent = fixture.root.parent().unwrap().to_path_buf();
    let superproject = parent.join("super");
    std::fs::create_dir(&superproject).unwrap();
    run(&superproject, &["init", "--quiet", "--initial-branch=main"]);
    configure(&superproject);
    run(
        &superproject,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "--quiet",
            "../lib",
            "mods/lib",
        ],
    );
    let submodule = superproject.join("mods").join("lib");
    let repository = gent_git::Repository::require(&submodule).unwrap();
    assert_eq!(repository.main_root(), gent_git::native(&submodule));
    assert_eq!(
        gent_git::default_worktree_path(&repository, "x"),
        gent_git::native(&superproject.join("mods"))
            .join(".gent-worktrees")
            .join("lib")
            .join("x")
    );
    run(&submodule, &["worktree", "add", "--quiet", "../lib-linked"]);
    let linked =
        gent_git::Repository::require(&superproject.join("mods").join("lib-linked")).unwrap();
    assert_eq!(linked.main_root(), gent_git::native(&submodule));
    let separate = parent.join("checkout");
    run(
        &parent,
        &[
            "init",
            "--quiet",
            "--separate-git-dir",
            parent.join("store.git").to_str().unwrap(),
            "checkout",
        ],
    );
    let repository = gent_git::Repository::require(&separate).unwrap();
    assert_eq!(repository.main_root(), gent_git::native(&separate));
}
