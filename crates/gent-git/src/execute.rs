use std::path::Path;

use gent_types::{
    WorkspaceGitErrorCode, WorkspaceGitFailure, WorkspaceGitOperation as Operation,
    WorkspaceGitResult,
};

use crate::{
    branch_ops, diff, graph, history, index_ops, remote, repository::Repository, stash,
    status::status, worktrees,
};

pub fn execute(
    directory: &Path,
    operation: &Operation,
) -> Result<WorkspaceGitResult, WorkspaceGitFailure> {
    transfer(directory, operation)?;
    execute_local(directory, operation)
}

pub fn transfer(directory: &Path, operation: &Operation) -> Result<(), WorkspaceGitFailure> {
    if !operation.is_network() {
        return Ok(());
    }
    let repository = Repository::require(directory)?;
    match operation {
        Operation::Fetch => remote::fetch(&repository),
        Operation::Push => remote::push(&repository),
        Operation::Pull => remote::fetch_upstream(&repository),
        _ => Ok(()),
    }
}

pub fn execute_local(
    directory: &Path,
    operation: &Operation,
) -> Result<WorkspaceGitResult, WorkspaceGitFailure> {
    match operation {
        Operation::Status => Ok(WorkspaceGitResult::Status {
            status: Repository::open(directory)?
                .map(|repository| status(&repository))
                .transpose()?,
        }),
        Operation::SubRepositories => Ok(WorkspaceGitResult::SubRepositories {
            paths: crate::workspace_repositories(directory)?,
        }),
        operation => repository_operation(&Repository::require(directory)?, operation),
    }
}

fn repository_operation(
    repository: &Repository,
    operation: &Operation,
) -> Result<WorkspaceGitResult, WorkspaceGitFailure> {
    if let Some(result) = read(repository, operation)? {
        return Ok(result);
    }
    let lock = repository.git_dir().join("index.lock");
    let locked_before = lock.exists();
    let applied = apply(repository, operation);
    if matches!(&applied, Err(failure) if failure.code == WorkspaceGitErrorCode::TimedOut)
        && !locked_before
    {
        let _ = std::fs::remove_file(&lock);
    }
    applied
}

fn apply(
    repository: &Repository,
    operation: &Operation,
) -> Result<WorkspaceGitResult, WorkspaceGitFailure> {
    if let Operation::AddWorktree {
        branch,
        start_point,
    } = operation
    {
        let added = worktrees::add_worktree(repository, branch, start_point.as_deref())?;
        return Ok(WorkspaceGitResult::WorktreeAdded {
            path: added.path,
            branch: branch.clone(),
            status: Some(status(repository)?),
        });
    }
    mutate(repository, operation)?;
    let removed =
        matches!(operation, Operation::RemoveWorktree { .. }) && !repository.root().exists();
    Ok(WorkspaceGitResult::Applied {
        status: if removed {
            None
        } else {
            Some(status(repository)?)
        },
    })
}

fn read(
    repository: &Repository,
    operation: &Operation,
) -> Result<Option<WorkspaceGitResult>, WorkspaceGitFailure> {
    Ok(Some(match operation {
        Operation::History {
            revision,
            skip,
            limit,
        } => {
            let (commits, has_more) =
                history::history(repository, revision.as_deref(), *skip, *limit)?;
            WorkspaceGitResult::History { commits, has_more }
        }
        Operation::Graph {
            limit,
            cursor,
            refs,
            search,
        } => graph::graph(
            repository,
            &graph::GraphRead {
                limit: *limit,
                cursor: cursor.as_deref(),
                refs,
                search: search.as_deref(),
            },
            None,
        )?,
        Operation::CommitMessage { revision } => WorkspaceGitResult::CommitMessage {
            message: history::commit_message(repository, revision.as_deref())?,
        },
        Operation::Branches => WorkspaceGitResult::Branches {
            branches: history::branches(repository)?,
        },
        Operation::Stashes => WorkspaceGitResult::Stashes {
            stashes: history::stashes(repository)?,
        },
        Operation::Worktrees => WorkspaceGitResult::Worktrees {
            worktrees: worktrees::worktrees(repository)?,
        },
        Operation::Diff {
            scope,
            path,
            commit,
            base,
            include_uncommitted,
        } => diff::diff(
            repository,
            &diff::DiffRead {
                scope: *scope,
                path: path.as_deref(),
                commit: commit.as_deref(),
                base: base.as_deref(),
                include_uncommitted: *include_uncommitted,
            },
        )?,
        Operation::WriteText { .. }
        | Operation::PullRequestState { .. }
        | Operation::CreatePullRequest { .. } => {
            return Err(WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::InvalidRequest,
                "gentd answers this operation, not Git",
            ));
        }
        _ => return Ok(None),
    }))
}

fn mutate(repository: &Repository, operation: &Operation) -> Result<(), WorkspaceGitFailure> {
    match operation {
        Operation::Stage { paths } => index_ops::stage(repository, paths),
        Operation::StageAll => index_ops::stage_all(repository),
        Operation::Unstage { paths } => index_ops::unstage(repository, paths),
        Operation::UnstageAll => index_ops::unstage_all(repository),
        Operation::Discard { paths } => index_ops::discard(repository, paths),
        Operation::Commit { message, amend } => branch_ops::commit(repository, message, *amend),
        Operation::CheckoutBranch { branch } => branch_ops::checkout_branch(repository, branch),
        Operation::CheckoutCommit { commit } => branch_ops::checkout_commit(repository, commit),
        Operation::CreateBranch {
            name,
            start_point,
            checkout,
        } => branch_ops::create_branch(repository, name, start_point.as_deref(), *checkout),
        Operation::DeleteBranch { name, force } => {
            branch_ops::delete_branch(repository, name, *force)
        }
        Operation::Merge { branch } => branch_ops::merge(repository, branch),
        Operation::CherryPick { commit } => branch_ops::cherry_pick(repository, commit),
        Operation::AbortOperation => branch_ops::abort(repository),
        Operation::ContinueOperation => branch_ops::continue_operation(repository),
        Operation::StashSave { message } => stash::stash_save(repository, message.as_deref()),
        Operation::StashApply { index, hash } => stash::stash(repository, "apply", *index, hash),
        Operation::StashPop { index, hash } => stash::stash(repository, "pop", *index, hash),
        Operation::StashDrop { index, hash } => stash::stash(repository, "drop", *index, hash),
        Operation::Pull => remote::integrate_upstream(repository),
        Operation::RemoveWorktree { path, force } => {
            worktrees::remove_worktree(repository, path, *force)
        }
        Operation::Status
        | Operation::SubRepositories
        | Operation::History { .. }
        | Operation::CommitMessage { .. }
        | Operation::Graph { .. }
        | Operation::Fetch
        | Operation::Push
        | Operation::Branches
        | Operation::Stashes
        | Operation::Worktrees
        | Operation::Diff { .. }
        | Operation::WriteText { .. }
        | Operation::PullRequestState { .. }
        | Operation::CreatePullRequest { .. }
        | Operation::AddWorktree { .. } => Ok(()),
    }
}

pub fn status_of(directory: &Path) -> Option<gent_types::WorkspaceGitStatus> {
    Repository::open(directory)
        .ok()
        .flatten()
        .and_then(|repository| status(&repository).ok())
}

#[cfg(test)]
#[path = "execute_tests.rs"]
mod tests;
