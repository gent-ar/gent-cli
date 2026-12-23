use std::collections::HashMap;

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::{
    remote::{default_remote, remotes},
    repository::Repository,
    runner::git,
    together::together,
};

const PARENT_REMOTE: &str = "upstream";

#[derive(Debug)]
pub(crate) struct BaseBranch {
    pub(crate) name: String,
    pub(crate) branch: String,
    pub(crate) remote: Option<String>,
    references: Vec<String>,
}

impl BaseBranch {
    pub(crate) fn find(
        repository: &Repository,
        chosen: Option<&str>,
    ) -> Result<Self, WorkspaceGitFailure> {
        let ((remotes, current), known) = together(
            || together(|| remotes(repository), || symbolic(repository, "HEAD")),
            || branches(repository),
        );
        let (remotes, current, known) = (remotes?, current?, known?);
        let own = default_remote(&remotes);
        let parent = remotes
            .iter()
            .find(|remote| *remote == PARENT_REMOTE)
            .or(own);
        let mut candidates = Vec::new();
        if let Some(chosen) = chosen {
            candidates.push(chosen.to_owned());
        } else {
            for remote in [parent, own].into_iter().flatten() {
                candidates.extend(remote_default(repository, &known, remote)?);
            }
            candidates.extend(["main".to_owned(), "master".to_owned()]);
        }
        for name in candidates {
            let local = format!("refs/heads/{name}");
            let tracked = format!("refs/remotes/{name}");
            let named = remotes
                .iter()
                .filter(|remote| branch_of(&name, remote).is_some())
                .max_by_key(|remote| remote.len())
                .filter(|_| known.contains_key(&tracked));
            let (remote, branch, mut references) = match named {
                Some(remote) => (
                    Some(remote),
                    branch_of(&name, remote).unwrap_or(&name).to_owned(),
                    vec![tracked],
                ),
                None => (
                    parent,
                    name.clone(),
                    [parent, own]
                        .into_iter()
                        .flatten()
                        .map(|remote| format!("refs/remotes/{remote}/{name}"))
                        .collect(),
                ),
            };
            references.push(local.clone());
            references.dedup();
            references.retain(|reference| known.contains_key(reference));
            if references.is_empty() {
                continue;
            }
            if current.as_ref() == Some(&local) {
                break;
            }
            return Ok(Self {
                name,
                branch,
                remote: remote.cloned(),
                references,
            });
        }
        Err(missing("choose a branch to compare with"))
    }

    pub(crate) fn merge_base(
        &self,
        repository: &Repository,
    ) -> Result<String, WorkspaceGitFailure> {
        let output = git(["merge-base", "HEAD"])
            .args(&self.references)
            .run(repository.root())?;
        output
            .success
            .then(|| crate::workspace_changes::text(output.stdout))
            .ok_or_else(|| missing(&format!("the branch shares no commit with {}", self.name)))?
    }
}

fn missing(message: &str) -> WorkspaceGitFailure {
    WorkspaceGitFailure::new(WorkspaceGitErrorCode::NoBaseBranch, message)
}

fn branch_of<'a>(name: &'a str, remote: &str) -> Option<&'a str> {
    name.strip_prefix(remote)?.strip_prefix('/')
}

fn branches(repository: &Repository) -> Result<HashMap<String, String>, WorkspaceGitFailure> {
    let listing = git([
        "for-each-ref",
        "--format=%(refname) %(symref)",
        "refs/heads",
        "refs/remotes",
    ])
    .succeed(repository.root())?;
    Ok(listing
        .text()?
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, target)| (name.to_owned(), target.to_owned()))
        .collect())
}

fn remote_default(
    repository: &Repository,
    known: &HashMap<String, String>,
    remote: &str,
) -> Result<Option<String>, WorkspaceGitFailure> {
    let prefix = format!("refs/remotes/{remote}/");
    let head = format!("{prefix}HEAD");
    let target = match known.get(&head) {
        Some(target) => Some(target.clone()),
        None => symbolic(repository, &head)?,
    };
    Ok(target.and_then(|reference| reference.strip_prefix(&prefix).map(str::to_owned)))
}

fn symbolic(
    repository: &Repository,
    reference: &str,
) -> Result<Option<String>, WorkspaceGitFailure> {
    let output = git(["symbolic-ref", "--quiet", reference]).run(repository.root())?;
    Ok(output
        .success
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned()))
}
