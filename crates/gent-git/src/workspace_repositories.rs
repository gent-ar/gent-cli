use std::path::{Path, PathBuf};

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::{
    repository::native,
    runner::git,
    together::{each, together},
};

const MAX_DEPTH: usize = 3;
const MAX_DIRECTORIES: usize = 10_000;

pub fn workspace_repositories(workspace: &Path) -> Result<Vec<String>, WorkspaceGitFailure> {
    let workspace = workspace.canonicalize().map_err(|_| {
        WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::InvalidPath,
            format!("{} is not an accessible directory", workspace.display()),
        )
    })?;
    let candidates = marked_directories(&workspace);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let (own, found) = together(
        || repository(&workspace).map(|found| found.common_dir),
        || each(&candidates, |candidate| repository(candidate)),
    );
    let nested = candidates
        .into_iter()
        .zip(found)
        .filter(|(candidate, found)| {
            found.as_ref().is_some_and(|found| {
                found.top_level == *candidate && Some(&found.common_dir) != own.as_ref()
            })
        })
        .map(|(candidate, _)| candidate)
        .collect();
    Ok(presented(&workspace, own.is_some(), nested))
}

fn marked_directories(workspace: &Path) -> Vec<PathBuf> {
    let mut marked = Vec::new();
    let mut pending = vec![(workspace.to_path_buf(), 0)];
    let mut visited = 0;
    while let Some((directory, depth)) = pending.pop() {
        for child in child_directories(&directory) {
            visited += 1;
            if visited > MAX_DIRECTORIES {
                return marked;
            }
            if child.join(".git").exists() {
                marked.push(child.clone());
            }
            if depth + 1 < MAX_DEPTH {
                pending.push((child, depth + 1));
            }
        }
    }
    marked
}

struct Repository {
    top_level: PathBuf,
    common_dir: PathBuf,
}

fn repository(directory: &Path) -> Option<Repository> {
    let output = git(["rev-parse", "--show-toplevel", "--git-common-dir"])
        .succeed(directory)
        .ok()?;
    let mut lines = output.text().ok()?.lines();
    let top_level = Path::new(lines.next()?).canonicalize().ok()?;
    let common_dir = directory.join(lines.next()?).canonicalize().ok()?;
    Some(Repository {
        top_level,
        common_dir,
    })
}

fn child_directories(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut children = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            !entry.file_name().to_string_lossy().starts_with('.')
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    children.sort_by(|left, right| right.cmp(left));
    children
}

fn presented(
    workspace: &Path,
    workspace_is_repository: bool,
    mut nested: Vec<PathBuf>,
) -> Vec<String> {
    if nested.is_empty() {
        return Vec::new();
    }
    nested.sort();
    workspace_is_repository
        .then(|| workspace.to_path_buf())
        .into_iter()
        .chain(nested)
        .map(|path| native(&path).display().to_string())
        .collect()
}

#[cfg(test)]
#[path = "workspace_repositories_tests.rs"]
mod tests;
