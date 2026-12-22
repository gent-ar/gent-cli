use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure, WorkspaceGitSequence};

use crate::{
    history::require_revision, link_guard::require_unlinked_tree, repository::Repository,
    runner::git, status::sequence, worktrees::require_branch_name,
};

pub(crate) fn commit(
    repository: &Repository,
    message: &str,
    amend: bool,
) -> Result<(), WorkspaceGitFailure> {
    let message = message.trim();
    let command = match (message.is_empty(), amend) {
        (true, true) => git(["commit", "--amend", "--no-edit"]),
        (true, false) => {
            return Err(WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::InvalidRequest,
                "a commit needs a message",
            ));
        }
        (false, amend) => {
            let command = git(["commit", "--file=-"]).stdin(message.as_bytes().to_vec());
            if amend {
                command.args(["--amend"])
            } else {
                command
            }
        }
    };
    command.succeed(repository.root()).map(drop)
}

pub(crate) fn checkout_branch(
    repository: &Repository,
    branch: &str,
) -> Result<(), WorkspaceGitFailure> {
    require_revision(branch)?;
    require_unlinked_tree(repository, &["HEAD", branch], &[])?;
    if exists(repository, &format!("refs/heads/{branch}"))? {
        return git(["switch", "--no-guess", branch])
            .succeed(repository.root())
            .map(drop);
    }
    if exists(repository, &format!("refs/remotes/{branch}"))? {
        let local = branch.split_once('/').map_or(branch, |(_, name)| name);
        if exists(repository, &format!("refs/heads/{local}"))? {
            return git(["switch", "--no-guess", local])
                .succeed(repository.root())
                .map(drop);
        }
        return git(["switch", "--track", branch])
            .succeed(repository.root())
            .map(drop);
    }
    Err(WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::InvalidRequest,
        format!("branch {branch} does not exist"),
    ))
}

pub(crate) fn checkout_commit(
    repository: &Repository,
    commit: &str,
) -> Result<(), WorkspaceGitFailure> {
    require_revision(commit)?;
    require_unlinked_tree(repository, &["HEAD", commit], &[])?;
    git(["switch", "--detach", commit])
        .succeed(repository.root())
        .map(drop)
}

pub(crate) fn create_branch(
    repository: &Repository,
    name: &str,
    start_point: Option<&str>,
    checkout: bool,
) -> Result<(), WorkspaceGitFailure> {
    require_branch_name(repository, name)?;
    if let Some(start_point) = start_point {
        require_revision(start_point)?;
    }
    if checkout {
        require_unlinked_tree(repository, &["HEAD", start_point.unwrap_or("HEAD")], &[])?;
    }
    let command = if checkout {
        git(["switch", "--create", name])
    } else {
        git(["branch", "--", name])
    };
    command
        .args(start_point.iter())
        .succeed(repository.root())
        .map(drop)
}

pub(crate) fn delete_branch(
    repository: &Repository,
    name: &str,
    force: bool,
) -> Result<(), WorkspaceGitFailure> {
    require_revision(name)?;
    git(["branch", if force { "-D" } else { "-d" }, "--", name])
        .succeed(repository.root())
        .map(drop)
}

pub(crate) fn merge(repository: &Repository, branch: &str) -> Result<(), WorkspaceGitFailure> {
    require_revision(branch)?;
    require_unlinked_tree(repository, &["HEAD", branch], &[])?;
    git(["merge", "--no-edit", branch])
        .succeed(repository.root())
        .map(drop)
}

pub(crate) fn cherry_pick(
    repository: &Repository,
    commit: &str,
) -> Result<(), WorkspaceGitFailure> {
    require_revision(commit)?;
    require_unlinked_tree(repository, &["HEAD", commit], &[])?;
    git(["cherry-pick", commit])
        .succeed(repository.root())
        .map(drop)
}

pub(crate) fn abort(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    let command = match in_progress(repository)? {
        WorkspaceGitSequence::Merge => ["merge", "--abort"],
        WorkspaceGitSequence::Rebase => ["rebase", "--abort"],
        WorkspaceGitSequence::CherryPick => ["cherry-pick", "--abort"],
        WorkspaceGitSequence::Revert => ["revert", "--abort"],
    };
    require_unlinked_tree(repository, &["HEAD", "ORIG_HEAD"], &[])?;
    git(command).succeed(repository.root()).map(drop)
}

pub(crate) fn continue_operation(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    let command = match in_progress(repository)? {
        WorkspaceGitSequence::Merge => ["commit", "--no-edit"],
        WorkspaceGitSequence::Rebase => ["rebase", "--continue"],
        WorkspaceGitSequence::CherryPick => ["cherry-pick", "--continue"],
        WorkspaceGitSequence::Revert => ["revert", "--continue"],
    };
    require_unlinked_tree(repository, &["HEAD"], &[])?;
    git(command).succeed(repository.root()).map(drop)
}

fn in_progress(repository: &Repository) -> Result<WorkspaceGitSequence, WorkspaceGitFailure> {
    sequence(repository).ok_or_else(|| {
        WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::NoOperationInProgress,
            "no merge, rebase, cherry-pick or revert is in progress",
        )
    })
}

pub(crate) fn exists(
    repository: &Repository,
    reference: &str,
) -> Result<bool, WorkspaceGitFailure> {
    Ok(git(["show-ref", "--verify", "--quiet", reference])
        .run(repository.root())?
        .success)
}
