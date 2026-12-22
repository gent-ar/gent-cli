use std::{path::Path, process::Command, time::Duration};

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitOperation};

use crate::runner::DEADLINE_OVERRIDE;

fn git(directory: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args(args)
            .current_dir(directory)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn a_commit_whose_hook_outlives_the_deadline_is_stopped_with_its_children_and_lock() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    git(root, &["init", "--quiet", "--initial-branch=main"]);
    git(root, &["config", "user.email", "gent@example.invalid"]);
    git(root, &["config", "user.name", "Gent Test"]);
    let hook = root.join(".git").join("hooks").join("pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nsleep 6\ntouch hook-finished\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(root.join("a.txt"), "a\n").unwrap();
    git(root, &["add", "a.txt"]);
    DEADLINE_OVERRIDE.with(|deadline| deadline.set(Some(Duration::from_secs(2))));
    let started = std::time::Instant::now();
    let failure = crate::execute(
        root,
        &WorkspaceGitOperation::Commit {
            message: "slow".into(),
            amend: false,
        },
    )
    .unwrap_err();
    DEADLINE_OVERRIDE.with(|deadline| deadline.set(None));
    assert_eq!(failure.code, WorkspaceGitErrorCode::TimedOut);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert!(!root.join(".git").join("index.lock").exists());
    std::thread::sleep(Duration::from_secs(7));
    assert!(!root.join("hook-finished").exists());
    git(root, &["commit", "--quiet", "--no-verify", "-m", "after"]);
}
