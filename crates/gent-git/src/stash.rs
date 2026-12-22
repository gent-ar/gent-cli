use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::{link_guard::require_unlinked_tree, repository::Repository, runner::git};

pub(crate) fn stash_save(
    repository: &Repository,
    message: Option<&str>,
) -> Result<(), WorkspaceGitFailure> {
    let mut command = git(["stash", "push", "--include-untracked"]);
    if let Some(message) = message.map(str::trim).filter(|message| !message.is_empty()) {
        command = command.args(["--message", message]);
    }
    let output = command.succeed(repository.root())?;
    if String::from_utf8_lossy(&output.stdout).contains("No local changes to save") {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::NothingToCommit,
            "No local changes to save",
        ));
    }
    Ok(())
}

pub(crate) fn stash(
    repository: &Repository,
    action: &str,
    index: u32,
    hash: &str,
) -> Result<(), WorkspaceGitFailure> {
    let selector = format!("stash@{{{index}}}");
    let current = git(["rev-parse", "--verify", "--quiet", &selector]).run(repository.root())?;
    let current = String::from_utf8_lossy(&current.stdout);
    if hash.is_empty() || current.trim() != hash {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::StashChanged,
            format!("{selector} is no longer the stash {hash}; reload the stash list"),
        ));
    }
    if action != "drop" {
        let untracked = format!("{hash}^3");
        require_unlinked_tree(repository, &["HEAD", hash, &untracked], &[])?;
    }
    git(["stash", action, &selector])
        .succeed(repository.root())
        .map(drop)
}
