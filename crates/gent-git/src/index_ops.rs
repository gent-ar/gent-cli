use gent_types::WorkspaceGitFailure;

use crate::link_guard::{
    crossed, excluding, link_inside, require_direct, require_unlinked_tree, through_link, unlink,
};
use crate::{
    history::has_commits, links::is_link, repository::Repository, runner::git, status::status,
};

pub(crate) fn stage(repository: &Repository, paths: &[String]) -> Result<(), WorkspaceGitFailure> {
    let paths = Repository::relative_paths(paths)?;
    require_direct(repository, &paths)?;
    add(repository, Repository::pathspecs(&paths))
}

pub(crate) fn stage_all(repository: &Repository) -> Result<(), WorkspaceGitFailure> {
    add(repository, vec![".".to_owned()])
}

fn add(repository: &Repository, pathspecs: Vec<String>) -> Result<(), WorkspaceGitFailure> {
    let changed = git([
        "ls-files",
        "-z",
        "--others",
        "--modified",
        "--exclude-standard",
        "--",
    ])
    .args(&pathspecs)
    .succeed(repository.root())?;
    let links = crossed(
        repository,
        changed.text()?.split('\0').filter(|path| !path.is_empty()),
    );
    git(["add", "--all", "--"])
        .args(pathspecs)
        .args(excluding(&links))
        .succeed(repository.root())
        .map(drop)
}

pub(crate) fn unstage(
    repository: &Repository,
    paths: &[String],
) -> Result<(), WorkspaceGitFailure> {
    let mut paths = Repository::relative_paths(paths)?;
    let current = status(repository)?;
    let originals = current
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
    let command = if current.unborn {
        git([
            "rm",
            "--cached",
            "-r",
            "--force",
            "--quiet",
            "--ignore-unmatch",
            "--",
        ])
    } else {
        git(["reset", "--quiet", "--"])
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
    require_direct(repository, &paths)?;
    let root = repository.root();
    let (links, paths): (Vec<String>, Vec<String>) = paths
        .into_iter()
        .partition(|path| is_link(&root.join(path)));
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
    let (untracked, mut tracked): (Vec<String>, Vec<String>) = paths
        .into_iter()
        .partition(|path| intended.contains(path) || new_file(path, |index, _| index == '?'));
    if let Some(link) = untracked.iter().find_map(|path| link_inside(root, path)) {
        return Err(through_link(&link));
    }
    if !tracked.is_empty() {
        require_unlinked_tree(repository, &[], &Repository::pathspecs(&tracked))?;
    }
    let mut restored = Vec::new();
    for link in &links {
        let listed = git(["ls-files", "-z", "--"])
            .args(Repository::pathspecs(std::slice::from_ref(link)))
            .succeed(root)?;
        if !listed.stdout.is_empty() {
            restored.push(link.clone());
        }
    }
    for link in &links {
        unlink(&root.join(link))?;
    }
    tracked.extend(restored);
    if !intended.is_empty() {
        git(["rm", "--cached", "--force", "--quiet", "--"])
            .args(Repository::pathspecs(&intended))
            .succeed(root)?;
    }
    if !tracked.is_empty() {
        git(["checkout", "--"])
            .args(Repository::pathspecs(&tracked))
            .succeed(root)?;
    }
    if !untracked.is_empty() {
        git(["clean", "--force", "-x", "--quiet", "--"])
            .args(Repository::pathspecs(&untracked))
            .succeed(root)?;
    }
    Ok(())
}
