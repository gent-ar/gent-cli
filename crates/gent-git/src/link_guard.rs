use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::links::{is_link, link_between};
use crate::{
    repository::Repository,
    runner::git,
    together::{each, together},
};

pub(crate) fn through_link(link: &Path) -> WorkspaceGitFailure {
    WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::LinkInPath,
        format!(
            "{} is a link to another folder; Gentd does not change files through it",
            link.display().to_string().replace('\\', "/")
        ),
    )
}

pub(crate) fn require_direct(
    repository: &Repository,
    paths: &[String],
) -> Result<(), WorkspaceGitFailure> {
    paths
        .iter()
        .find_map(|path| link_between(repository.root(), Path::new(path)))
        .map_or(Ok(()), |link| Err(through_link(&link)))
}

pub(crate) fn crossed<'a>(
    repository: &Repository,
    paths: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let links = paths
        .into_iter()
        .filter_map(|path| link_between(repository.root(), Path::new(path)))
        .map(|link| link.display().to_string().replace('\\', "/"))
        .collect::<BTreeSet<_>>();
    links.into_iter().collect()
}

pub(crate) fn excluding(links: &[String]) -> Vec<String> {
    links
        .iter()
        .map(|link| format!(":(exclude,literal){link}"))
        .collect()
}

pub(crate) fn require_unlinked_tree(
    repository: &Repository,
    revisions: &[&str],
    pathspecs: &[String],
) -> Result<(), WorkspaceGitFailure> {
    let mut directories = BTreeSet::new();
    let (index, trees) = together(
        || {
            git(["ls-files", "-z", "--"])
                .args(pathspecs)
                .succeed(repository.root())
        },
        || {
            each(revisions, |revision| {
                git(["ls-tree", "-r", "-d", "-z", "--name-only", *revision]).run(repository.root())
            })
        },
    );
    collect(&index?.stdout, false, &mut directories)?;
    for tree in trees {
        let tree = tree?;
        if tree.success {
            collect(&tree.stdout, true, &mut directories)?;
        }
    }
    directories
        .into_iter()
        .find(|directory| is_link(&repository.root().join(directory)))
        .map_or(Ok(()), |link| Err(through_link(Path::new(&link))))
}

fn collect(
    listing: &[u8],
    entries_are_directories: bool,
    directories: &mut BTreeSet<String>,
) -> Result<(), WorkspaceGitFailure> {
    let text = std::str::from_utf8(listing).map_err(|_| {
        WorkspaceGitFailure::new(WorkspaceGitErrorCode::GitFailed, "git returned non-UTF-8")
    })?;
    for entry in text.split('\0').filter(|entry| !entry.is_empty()) {
        if entries_are_directories {
            directories.insert(entry.to_owned());
        }
        let mut end = 0;
        while let Some(offset) = entry[end..].find('/') {
            end += offset;
            directories.insert(entry[..end].to_owned());
            end += 1;
        }
    }
    Ok(())
}

pub(crate) fn link_inside(root: &Path, relative: &str) -> Option<PathBuf> {
    let mut pending = vec![PathBuf::from(relative)];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(&directory)) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = directory.join(entry.file_name());
            if kind.is_symlink() {
                return Some(path);
            }
            if kind.is_dir() {
                pending.push(path);
            }
        }
    }
    None
}

pub(crate) fn unlink(path: &Path) -> Result<(), WorkspaceGitFailure> {
    std::fs::remove_dir(path)
        .or_else(|_| std::fs::remove_file(path))
        .map_err(|error| {
            WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::GitFailed,
                format!("could not remove the link {}: {error}", path.display()),
            )
        })
}
