use std::path::Path;

use gent_types::{
    WorkspaceGitErrorCode as Code, WorkspaceGitOperation as Operation, WorkspaceGitResult,
};

use crate::support::{Fixture, status_at};

#[test]
fn adds_a_worktree_beside_the_repository_and_refuses_to_remove_it_with_uncommitted_work() {
    let fixture = Fixture::committed("my repo");
    let WorkspaceGitResult::WorktreeAdded { path, branch, .. } =
        fixture.execute(Operation::AddWorktree {
            branch: "feature/caf\u{e9}-login".into(),
            start_point: None,
        })
    else {
        panic!("expected an added worktree");
    };
    assert_eq!(branch, "feature/caf\u{e9}-login");
    let expected = fixture
        .root
        .parent()
        .unwrap()
        .join(".gent-worktrees")
        .join("my repo")
        .join("feature-caf\u{e9}-login");
    assert_eq!(Path::new(&path), gent_git::native(&expected));
    assert!(!path.starts_with(r"\\?\"));
    let status = status_at(Path::new(&path));
    assert_eq!(status.branch.as_deref(), Some("feature/caf\u{e9}-login"));
    assert_eq!(status.repository_root, path);
    let WorkspaceGitResult::Worktrees { worktrees } = fixture.execute(Operation::Worktrees) else {
        panic!("expected worktrees");
    };
    assert_eq!(worktrees.len(), 2);
    assert!(worktrees[0].is_main);
    assert_eq!(worktrees[1].path, path);
    let again = fixture.execute(Operation::AddWorktree {
        branch: "feature/caf\u{e9}-login".into(),
        start_point: None,
    });
    assert!(matches!(again, WorkspaceGitResult::WorktreeAdded { path: same, .. } if same == path));
    std::fs::write(Path::new(&path).join("dirty.txt"), "dirty\n").unwrap();
    let refused = gent_git::execute(
        &fixture.root,
        &Operation::RemoveWorktree {
            path: path.clone(),
            force: false,
        },
    )
    .unwrap_err();
    assert_eq!(refused.code, Code::WorktreeDirty, "{}", refused.message);
    fixture.execute(Operation::RemoveWorktree {
        path: path.clone(),
        force: true,
    });
    assert!(!Path::new(&path).exists());
    let main = fixture.root.display().to_string();
    assert_eq!(
        gent_git::execute(
            &fixture.root,
            &Operation::RemoveWorktree {
                path: main,
                force: true
            }
        )
        .unwrap_err()
        .code,
        Code::InvalidRequest
    );
}

#[test]
fn removing_the_worktree_one_stands_in_succeeds_and_later_reads_say_it_is_gone() {
    let fixture = Fixture::committed("inside");
    let WorkspaceGitResult::WorktreeAdded { path, .. } = fixture.execute(Operation::AddWorktree {
        branch: "done".into(),
        start_point: None,
    }) else {
        panic!("expected an added worktree");
    };
    let removed = gent_git::execute(
        Path::new(&path),
        &Operation::RemoveWorktree {
            path: path.clone(),
            force: false,
        },
    )
    .unwrap();
    assert!(matches!(
        removed,
        WorkspaceGitResult::Applied { status: None }
    ));
    assert!(!Path::new(&path).exists());
    let gone = gent_git::execute(Path::new(&path), &Operation::Status).unwrap_err();
    assert_eq!(gone.code, Code::InvalidPath);
    assert!(
        gone.message.ends_with("no longer exists"),
        "{}",
        gone.message
    );
}

#[test]
fn a_worktree_watches_its_own_git_directory_and_the_shared_one() {
    let fixture = Fixture::committed("watched");
    let WorkspaceGitResult::WorktreeAdded { path, .. } = fixture.execute(Operation::AddWorktree {
        branch: "side".into(),
        start_point: None,
    }) else {
        panic!("expected an added worktree");
    };
    let repository = gent_git::Repository::require(Path::new(&path)).unwrap();
    let watched = repository.watched_directories();
    assert_eq!(watched[0], Path::new(&path));
    assert_eq!(watched[1], fixture.root.join(".git"));
    assert_eq!(watched.len(), 2);
    assert_eq!(repository.main_root(), fixture.root);
}
