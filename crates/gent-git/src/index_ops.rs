use gent_types::WorkspaceGitFailure;

use crate::{history::has_commits, repository::Repository, runner::git, status::status};

pub(crate) fn stage(repository: &Repository, paths: &[String]) -> Result<(), WorkspaceGitFailure> {
    let paths = Repository::relative_paths(paths)?;
    git(["add", "--all", "--"])
        .args(Repository::pathspecs(&paths))
        .succeed(repository.root())
        .map(drop)
}

pub(crate) fn stage_all(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    git(["add", "--all"]).succeed(repository.root()).map(drop)
}

pub(crate) fn unstage(
    repository: &Repository,
    paths: &[String],
) -> Result<(), WorkspaceGitFailure> {
    let mut paths = Repository::relative_paths(paths)?;
    let originals = status(repository)?
        .files
        .into_iter()
        .filter(|file| file.index_status == 'R' && paths.contains(&file.path))
        .filter_map(|file| file.original_path)
        .collect::<Vec<_>>();
    for original in originals {
        if !paths.contains(&original) {
            paths.push(original);
        }
    }
    let command = if has_commits(repository)? {
        git(["reset", "--quiet", "--"])
    } else {
        git([
            "rm",
            "--cached",
            "-r",
            "--force",
            "--quiet",
            "--ignore-unmatch",
            "--",
        ])
    };
    command
        .args(Repository::pathspecs(&paths))
        .succeed(repository.root())
        .map(drop)
}

pub(crate) fn unstage_all(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    let command = if has_commits(repository)? {
        git(["reset", "--quiet", "--", ":/"])
    } else {
        git([
            "rm",
            "--cached",
            "-r",
            "--force",
            "--quiet",
            "--ignore-unmatch",
            "--",
            ".",
        ])
    };
    command.succeed(repository.root()).map(drop)
}

pub(crate) fn discard(
    repository: &Repository,
    paths: &[String],
) -> Result<(), WorkspaceGitFailure> {
    let paths = Repository::relative_paths(paths)?;
    let current = status(repository)?;
    let new_file = |path: &String, wanted: fn(char, char) -> bool| {
        current
            .files
            .iter()
            .any(|file| &file.path == path && wanted(file.index_status, file.worktree_status))
    };
    let intended = paths
        .iter()
        .filter(|path| new_file(path, |index, worktree| index == ' ' && worktree == 'A'))
        .cloned()
        .collect::<Vec<_>>();
    if !intended.is_empty() {
        git(["rm", "--cached", "--force", "--quiet", "--"])
            .args(Repository::pathspecs(&intended))
            .succeed(repository.root())?;
    }
    let (untracked, tracked): (Vec<String>, Vec<String>) = paths
        .into_iter()
        .partition(|path| intended.contains(path) || new_file(path, |index, _| index == '?'));
    if !tracked.is_empty() {
        git(["checkout", "--"])
            .args(Repository::pathspecs(&tracked))
            .succeed(repository.root())?;
    }
    if !untracked.is_empty() {
        git(["clean", "--force", "-x", "--quiet", "--"])
            .args(Repository::pathspecs(&untracked))
            .succeed(repository.root())?;
    }
    Ok(())
}
