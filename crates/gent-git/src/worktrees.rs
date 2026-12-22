use std::path::{Path, PathBuf};

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure, WorkspaceGitWorktree};

use crate::{
    repository::{Repository, native},
    runner::git,
};

pub const WORKTREE_CONTAINER: &str = ".gent-worktrees";

pub fn worktrees(
    repository: &Repository,
) -> Result<Vec<WorkspaceGitWorktree>, WorkspaceGitFailure> {
    let output = git(["worktree", "list", "--porcelain", "-z"]).succeed(repository.root())?;
    Ok(parse(output.text()?))
}

fn parse(text: &str) -> Vec<WorkspaceGitWorktree> {
    let mut worktrees: Vec<WorkspaceGitWorktree> = Vec::new();
    for field in text.split('\0') {
        if let Some(path) = field.strip_prefix("worktree ") {
            worktrees.push(WorkspaceGitWorktree {
                path: native(Path::new(path)).display().to_string(),
                branch: None,
                head: None,
                is_main: worktrees.is_empty(),
                is_detached: false,
                is_locked: false,
            });
            continue;
        }
        let Some(current) = worktrees.last_mut() else {
            continue;
        };
        if let Some(head) = field.strip_prefix("HEAD ") {
            current.head = Some(head.to_owned());
        } else if let Some(branch) = field.strip_prefix("branch ") {
            current.branch = Some(
                branch
                    .strip_prefix("refs/heads/")
                    .unwrap_or(branch)
                    .to_owned(),
            );
        } else if field == "detached" {
            current.is_detached = true;
        } else if field == "locked" || field.starts_with("locked ") {
            current.is_locked = true;
        }
    }
    worktrees
}

#[must_use]
pub fn branch_slug(branch: &str) -> String {
    let slug = branch
        .chars()
        .map(|value| {
            if value.is_alphanumeric() || matches!(value, '.' | '_' | '-') {
                value
            } else {
                '-'
            }
        })
        .collect::<String>();
    let slug = slug.trim_matches(|value| value == '-' || value == '.');
    if slug.is_empty() {
        "worktree".to_owned()
    } else {
        slug.to_owned()
    }
}

#[must_use]
pub fn default_worktree_path(repository: &Repository, branch: &str) -> PathBuf {
    let main = repository.main_root();
    let name = main.file_name().map_or_else(
        || "repository".to_owned(),
        |name| name.to_string_lossy().into_owned(),
    );
    main.parent()
        .unwrap_or(main)
        .join(WORKTREE_CONTAINER)
        .join(name)
        .join(branch_slug(branch))
}

pub fn require_branch_name(
    repository: &Repository,
    branch: &str,
) -> Result<(), WorkspaceGitFailure> {
    let valid = !branch.starts_with('-')
        && git(["check-ref-format", "--branch", branch])
            .run(repository.root())?
            .success;
    if valid {
        return Ok(());
    }
    Err(WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::InvalidRequest,
        format!("{branch:?} is not a valid branch name"),
    ))
}

pub fn add_worktree(
    repository: &Repository,
    branch: &str,
    start_point: Option<&str>,
) -> Result<WorkspaceGitWorktree, WorkspaceGitFailure> {
    require_branch_name(repository, branch)?;
    let path = default_worktree_path(repository, branch);
    let registered = worktrees(repository)?;
    if let Some(existing) = registered
        .iter()
        .find(|worktree| Path::new(&worktree.path) == path)
    {
        if !path.is_dir() {
            unregister(repository, &path)?;
        } else if existing.branch.as_deref() == Some(branch) {
            return Ok(existing.clone());
        } else {
            return Err(WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::WorktreeExists,
                format!("{} is already a worktree", path.display()),
            ));
        }
    }
    if let Some(holder) = registered.iter().find(|worktree| {
        worktree.branch.as_deref() == Some(branch) && Path::new(&worktree.path) != path
    }) {
        let state = if Path::new(&holder.path).is_dir() {
            "is checked out in the worktree"
        } else {
            "is held by the worktree whose folder is missing at"
        };
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::WorktreeExists,
            format!("{branch} {state} {}", holder.path),
        ));
    }
    if path.exists() {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::WorktreeExists,
            format!("{} already exists", path.display()),
        ));
    }
    let local = git(["rev-parse", "--verify", "--quiet"])
        .args([format!("refs/heads/{branch}")])
        .run(repository.root())?
        .success;
    let mut command = git(["worktree", "add"]);
    if local {
        command = command.args([path.as_os_str(), branch.as_ref()]);
    } else {
        command = command.args(["-b", branch]).args([path.as_os_str()]);
        if let Some(start_point) = start_point {
            crate::history::require_revision(start_point)?;
            command = command.args([start_point]);
        }
    }
    command.succeed(repository.root())?;
    worktrees(repository)?
        .into_iter()
        .find(|worktree| path.is_dir() && Path::new(&worktree.path) == native(&path))
        .ok_or_else(|| {
            WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::GitFailed,
                format!("git did not register the worktree at {}", path.display()),
            )
        })
}

pub fn remove_worktree(
    repository: &Repository,
    path: &str,
    force: bool,
) -> Result<(), WorkspaceGitFailure> {
    let target = native(Path::new(path));
    let registered = worktrees(repository)?
        .into_iter()
        .find(|worktree| Path::new(&worktree.path) == target)
        .ok_or_else(|| {
            WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::InvalidPath,
                format!("{path} is not a worktree of this repository"),
            )
        })?;
    if registered.is_main {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::InvalidRequest,
            "the main worktree cannot be removed",
        ));
    }
    if registered.is_locked {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::InvalidRequest,
            format!("{path} is locked; unlock it before removing it"),
        ));
    }
    if !force && target.is_dir() {
        require_removable(&target, path)?;
    }
    std::fs::remove_dir_all(&target)
        .or_else(|error| match error.kind() {
            std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(error),
        })
        .map_err(|error| {
            WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::GitFailed,
                format!(
                    "{path} is partly deleted and still registered because {error}; \
                     close what is using it and remove it again with force to finish"
                ),
            )
        })?;
    unregister(repository, &target)
}

fn require_removable(target: &Path, path: &str) -> Result<(), WorkspaceGitFailure> {
    if !git(["status", "--porcelain", "-z", "--untracked-files=normal"])
        .succeed(target)?
        .stdout
        .is_empty()
    {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::WorktreeDirty,
            format!("{path} contains modified or untracked files"),
        ));
    }
    let staged = git(["ls-files", "-z", "--stage"]).succeed(target)?;
    let submodules = staged
        .text()?
        .split('\0')
        .filter_map(|entry| entry.strip_prefix("160000 "))
        .filter_map(|entry| entry.split_once('\t').map(|(_, name)| name))
        .filter(|name| target.join(name).join(".git").exists())
        .collect::<Vec<_>>();
    if submodules.is_empty() {
        return Ok(());
    }
    Err(WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::WorktreeDirty,
        format!(
            "{path} has initialized submodules ({}) whose repositories are deleted with it",
            submodules.join(", ")
        ),
    ))
}

fn unregister(repository: &Repository, path: &Path) -> Result<(), WorkspaceGitFailure> {
    git(["worktree", "remove", "--force"])
        .args([path.as_os_str()])
        .succeed(repository.common_dir())
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::{branch_slug, parse};

    #[test]
    fn slugs_keep_branch_names_readable_and_path_safe() {
        assert_eq!(branch_slug("feature/login page"), "feature-login-page");
        assert_eq!(branch_slug("caf\u{e9}"), "caf\u{e9}");
        assert_eq!(branch_slug("///"), "worktree");
    }

    #[test]
    fn parses_main_linked_detached_and_locked_worktrees() {
        let listing = "worktree /r\0HEAD a\0branch refs/heads/main\0\0worktree /w\0HEAD b\0detached\0locked\0\0";
        let parsed = parse(listing);
        assert_eq!(parsed.len(), 2);
        assert!(parsed[0].is_main);
        assert_eq!(parsed[0].branch.as_deref(), Some("main"));
        assert!(parsed[1].is_detached && parsed[1].is_locked && !parsed[1].is_main);
    }
}
