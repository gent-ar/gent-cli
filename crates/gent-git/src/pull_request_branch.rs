use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::{
    base_branch::BaseBranch,
    remote::{default_remote, remotes},
    repository::Repository,
    runner::{git, single_value},
    status::status,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PullRequestBranch {
    pub base: String,
    pub base_remote_url: String,
    pub head: String,
    pub head_remote_url: String,
    pub head_commit: String,
    pub unpushed: u32,
    pub is_pushed: bool,
}

pub fn pull_request_branch(
    repository: &Repository,
    base: Option<&str>,
) -> Result<PullRequestBranch, WorkspaceGitFailure> {
    let current = status(repository)?;
    let Some(branch) = current.branch.filter(|_| !current.unborn) else {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::InvalidRequest,
            "only a branch with commits can become a pull request",
        ));
    };
    let base = BaseBranch::find(repository, base)?;
    let remote = base.remote.as_deref().ok_or_else(|| {
        WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::NoRemote,
            "this repository has no remote for a pull request",
        )
    })?;
    let remotes = remotes(repository)?;
    let own = default_remote(&remotes).map_or(remote, String::as_str);
    let (head_remote, head) = published_as(repository, &branch)?
        .filter(|(_, name)| *name != base.branch)
        .unwrap_or_else(|| (own.to_owned(), branch));
    let head_commit = resolved(repository, "HEAD")?.ok_or_else(|| {
        WorkspaceGitFailure::new(WorkspaceGitErrorCode::GitFailed, "HEAD has no commit")
    })?;
    let published = resolved(repository, &format!("refs/remotes/{head_remote}/{head}"))?;
    let known = match &published {
        Some(published) => published.clone(),
        None => base.merge_base(repository)?,
    };
    let unpushed = git(["rev-list", "--count", &format!("{known}..HEAD")])
        .succeed(repository.root())
        .and_then(|output| single_value(output.stdout))?
        .parse()
        .unwrap_or(u32::MAX);
    Ok(PullRequestBranch {
        base_remote_url: remote_url(repository, remote)?,
        base: base.branch,
        head_remote_url: remote_url(repository, &head_remote)?,
        head,
        is_pushed: published.as_ref() == Some(&head_commit),
        head_commit,
        unpushed,
    })
}

fn published_as(
    repository: &Repository,
    branch: &str,
) -> Result<Option<(String, String)>, WorkspaceGitFailure> {
    let output = git([
        "for-each-ref",
        "--format=%(upstream:remotename)%00%(upstream:remoteref)",
        &format!("refs/heads/{branch}"),
    ])
    .succeed(repository.root())?;
    Ok(output.text()?.lines().next().and_then(|line| {
        let (remote, reference) = line.split_once('\0')?;
        let name = reference.strip_prefix("refs/heads/")?;
        (!remote.is_empty() && remote != ".").then(|| (remote.to_owned(), name.to_owned()))
    }))
}

fn resolved(
    repository: &Repository,
    reference: &str,
) -> Result<Option<String>, WorkspaceGitFailure> {
    let output = git([
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("{reference}^{{commit}}"),
    ])
    .run(repository.root())?;
    output
        .success
        .then(|| single_value(output.stdout))
        .transpose()
}

fn remote_url(repository: &Repository, remote: &str) -> Result<String, WorkspaceGitFailure> {
    git(["remote", "get-url", "--", remote])
        .succeed(repository.root())
        .and_then(|output| single_value(output.stdout))
}
