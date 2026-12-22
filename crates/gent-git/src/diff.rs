use gent_types::{WorkspaceGitDiffScope, WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::{repository::Repository, runner::git};

pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

const DIFF_FLAGS: [&str; 3] = ["--no-color", "--no-ext-diff", "--no-textconv"];

pub(crate) fn diff(
    repository: &Repository,
    scope: WorkspaceGitDiffScope,
    path: Option<&str>,
    commit: Option<&str>,
) -> Result<(String, bool), WorkspaceGitFailure> {
    let path = path.map(Repository::relative_path).transpose()?;
    let pathspec = path
        .iter()
        .map(|path| format!(":(literal){path}"))
        .collect::<Vec<_>>();
    let mut clip = Clip::default();
    match scope {
        WorkspaceGitDiffScope::Staged => {
            let output = git(["diff", "--cached"])
                .args(DIFF_FLAGS)
                .args(["--"])
                .args(&pathspec)
                .limit(MAX_DIFF_BYTES)
                .succeed(repository.root())?;
            clip.append(&output.stdout, output.truncated);
        }
        WorkspaceGitDiffScope::Commit => {
            let commit = commit.ok_or_else(|| {
                WorkspaceGitFailure::new(
                    WorkspaceGitErrorCode::InvalidRequest,
                    "a commit diff needs a commit",
                )
            })?;
            crate::history::require_revision(commit)?;
            let output = git(["show", "--format="])
                .args(DIFF_FLAGS)
                .args([commit, "--"])
                .args(&pathspec)
                .limit(MAX_DIFF_BYTES)
                .succeed(repository.root())?;
            clip.append(&output.stdout, output.truncated);
        }
        WorkspaceGitDiffScope::Worktree => {
            let output = git(["diff"])
                .args(DIFF_FLAGS)
                .args(["--"])
                .args(&pathspec)
                .limit(MAX_DIFF_BYTES)
                .succeed(repository.root())?;
            clip.append(&output.stdout, output.truncated);
            for untracked in untracked(repository, &pathspec)? {
                if clip.truncated {
                    break;
                }
                let output = git(["diff", "--no-index"])
                    .args(DIFF_FLAGS)
                    .args(["--", "/dev/null", untracked.as_str()])
                    .limit(MAX_DIFF_BYTES)
                    .run(repository.root())?;
                clip.append(&output.stdout, output.truncated);
            }
        }
    }
    Ok((
        String::from_utf8_lossy(&clip.text).into_owned(),
        clip.truncated,
    ))
}

#[derive(Default)]
struct Clip {
    text: Vec<u8>,
    truncated: bool,
}

impl Clip {
    fn append(&mut self, bytes: &[u8], clipped: bool) {
        let room = MAX_DIFF_BYTES.saturating_sub(self.text.len());
        self.text.extend_from_slice(&bytes[..bytes.len().min(room)]);
        self.truncated |= clipped || bytes.len() > room;
    }
}

fn untracked(
    repository: &Repository,
    pathspec: &[String],
) -> Result<Vec<String>, WorkspaceGitFailure> {
    let output = git(["ls-files", "--others", "--exclude-standard", "-z", "--"])
        .args(pathspec)
        .succeed(repository.root())?;
    Ok(output
        .text()?
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}
