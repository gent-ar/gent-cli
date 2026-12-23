use std::path::{Component, Path, PathBuf};

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::runner::git;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Repository {
    root: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    main_root: PathBuf,
}

impl Repository {
    pub fn open(directory: &Path) -> Result<Option<Self>, WorkspaceGitFailure> {
        if !directory.is_dir() {
            return Err(WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::InvalidPath,
                if directory.exists() {
                    format!("{} is not a directory", directory.display())
                } else {
                    format!("{} no longer exists", directory.display())
                },
            ));
        }
        let output = git([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-common-dir",
        ])
        .run(directory)?;
        if !output.success {
            if output
                .stderr
                .to_lowercase()
                .contains("not a git repository")
                || output.stderr.contains("must be run in a work tree")
            {
                return Ok(None);
            }
            return Err(crate::classify::classify(&output.stderr, ""));
        }
        let text = output.text()?;
        if let Some(failure) = crate::classify::outdated(text) {
            return Err(failure);
        }
        let mut lines = text.lines();
        let (Some(root), Some(git_dir), Some(common_dir)) =
            (lines.next(), lines.next(), lines.next())
        else {
            return Ok(None);
        };
        let root = native(Path::new(root));
        let git_dir = native(Path::new(git_dir));
        let common_dir = native(Path::new(common_dir));
        let main_root = main_root(&root, &git_dir, &common_dir)?;
        Ok(Some(Self {
            root,
            git_dir,
            common_dir,
            main_root,
        }))
    }

    pub fn require(directory: &Path) -> Result<Self, WorkspaceGitFailure> {
        Self::open(directory)?.ok_or_else(|| {
            WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::NotRepository,
                format!("{} is not inside a Git repository", directory.display()),
            )
        })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn root_text(&self) -> String {
        self.root.display().to_string()
    }

    pub(crate) fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    pub(crate) fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    #[must_use]
    pub fn main_root(&self) -> &Path {
        &self.main_root
    }

    #[must_use]
    pub fn watched_directories(&self) -> Vec<PathBuf> {
        let mut directories = vec![self.root.clone()];
        for candidate in [&self.common_dir, &self.git_dir] {
            if !directories
                .iter()
                .any(|existing| candidate.starts_with(existing))
            {
                directories.push(candidate.clone());
            }
        }
        directories
    }

    pub(crate) fn relative_path(path: &str) -> Result<String, WorkspaceGitFailure> {
        let invalid = || {
            WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::InvalidPath,
                format!("{path} is not a path inside the repository"),
            )
        };
        let normalized = path.replace('\\', "/");
        let candidate = Path::new(&normalized);
        if normalized.is_empty()
            || normalized.contains('\0')
            || candidate.is_absolute()
            || normalized.starts_with('/')
            || candidate
                .components()
                .any(|component| !matches!(component, Component::Normal(_) | Component::CurDir))
        {
            return Err(invalid());
        }
        Ok(normalized.trim_start_matches("./").to_owned())
    }

    pub(crate) fn pathspecs(paths: &[String]) -> Vec<String> {
        paths
            .iter()
            .map(|path| format!(":(literal){path}"))
            .collect()
    }

    pub(crate) fn relative_paths(paths: &[String]) -> Result<Vec<String>, WorkspaceGitFailure> {
        if paths.is_empty() {
            return Err(WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::InvalidRequest,
                "at least one path is required",
            ));
        }
        paths.iter().map(|path| Self::relative_path(path)).collect()
    }
}

#[must_use]
pub fn native(path: &Path) -> PathBuf {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim(&resolved)
}

fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.display().to_string();
    let text = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        text
    };
    if cfg!(windows) {
        PathBuf::from(text.replace('/', "\\"))
    } else {
        PathBuf::from(text)
    }
}

fn main_root(
    root: &Path,
    git_dir: &Path,
    common_dir: &Path,
) -> Result<PathBuf, WorkspaceGitFailure> {
    if git_dir == common_dir {
        return Ok(root.to_path_buf());
    }
    let configured = configured_worktree(root, &common_dir.join("config"))?;
    if !configured.is_empty() {
        let worktree = common_dir.join(&configured);
        return Ok(if worktree.is_dir() {
            native(&worktree)
        } else {
            worktree
        });
    }
    if common_dir.file_name().is_some_and(|name| name == ".git") {
        return Ok(common_dir
            .parent()
            .map_or_else(|| root.to_path_buf(), Path::to_path_buf));
    }
    Ok(common_dir.with_extension(""))
}

fn configured_worktree(root: &Path, config: &Path) -> Result<String, WorkspaceGitFailure> {
    let mentioned = std::fs::read(config).map_or(true, |text| {
        text.windows(8)
            .any(|word| word.eq_ignore_ascii_case(b"worktree"))
    });
    if !mentioned {
        return Ok(String::new());
    }
    let configured = git(["config", "--file"])
        .args([config.as_os_str()])
        .args(["--get", "core.worktree"])
        .run(root)?;
    Ok(String::from_utf8_lossy(&configured.stdout)
        .trim()
        .to_owned())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::strip_verbatim;

    #[test]
    fn verbatim_prefixes_never_reach_a_client() {
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\C:\work\repo"))
                .display()
                .to_string(),
            r"C:\work\repo"
        );
        assert_eq!(
            strip_verbatim(Path::new(r"\\?\UNC\server\share"))
                .display()
                .to_string(),
            r"\\server\share"
        );
    }
}
