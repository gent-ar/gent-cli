use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::{
    link_guard::require_unlinked_tree, repository::Repository, runner::git, status::status,
};

pub(crate) fn fetch(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    git(["fetch", "--all", "--prune"])
        .succeed(repository.root())
        .map(drop)
}

pub(crate) fn fetch_upstream(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    upstream(repository)?;
    git(["fetch"]).succeed(repository.root()).map(drop)
}

pub(crate) fn integrate_upstream(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    upstream(repository)?;
    require_unlinked_tree(repository, &["HEAD", "@{upstream}"], &[])?;
    let rebase = config(repository, "pull.rebase")?
        .is_some_and(|value| !matches!(value.as_str(), "false" | "no" | "off" | "0"));
    let command = if rebase {
        git(["rebase", "@{upstream}"])
    } else if config(repository, "pull.ff")?.as_deref() == Some("only") {
        git(["merge", "--no-edit", "--ff-only", "@{upstream}"])
    } else {
        git(["merge", "--no-edit", "@{upstream}"])
    };
    command.succeed(repository.root()).map(drop)
}

pub(crate) fn push(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    let current = status(repository)?;
    let Some(branch) = current.branch.filter(|_| !current.unborn) else {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::InvalidRequest,
            "only a branch with commits can be pushed",
        ));
    };
    let command = if current.upstream.is_some() {
        git(["push"])
    } else {
        git([
            "push".to_owned(),
            "--set-upstream".to_owned(),
            publish_remote(repository)?,
            branch,
        ])
    };
    command.succeed(repository.root()).map(drop)
}

fn upstream(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    let current = status(repository)?;
    if current.upstream.is_some() {
        return Ok(());
    }
    Err(WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::NoUpstream,
        "the current branch has no upstream branch to pull from",
    ))
}

fn config(repository: &Repository, key: &str) -> Result<Option<String>, WorkspaceGitFailure> {
    let output = git(["config", "--get", key]).run(repository.root())?;
    Ok(output.success.then(|| {
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .to_lowercase()
    }))
}

fn publish_remote(repository: &Repository) -> Result<String, WorkspaceGitFailure> {
    default_remote(&remotes(repository)?)
        .cloned()
        .ok_or_else(|| {
            WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::NoRemote,
                "this repository has no remote to publish to",
            )
        })
}

pub(crate) fn default_remote(remotes: &[String]) -> Option<&String> {
    remotes
        .iter()
        .find(|remote| *remote == "origin")
        .or_else(|| remotes.first())
}

pub(crate) fn remotes(repository: &Repository) -> Result<Vec<String>, WorkspaceGitFailure> {
    let output = git(["remote"]).succeed(repository.root())?;
    Ok(output
        .text()?
        .lines()
        .map(str::trim)
        .filter(|remote| !remote.is_empty())
        .map(str::to_owned)
        .collect())
}
