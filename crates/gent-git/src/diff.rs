use std::path::Path;

use gent_types::{
    WorkspaceGitDiffScope as Scope, WorkspaceGitErrorCode, WorkspaceGitFailure, WorkspaceGitResult,
};

use crate::{
    base_branch::BaseBranch,
    repository::Repository,
    runner::{Output, git},
    together::{AT_ONCE, each, together},
    workspace_changes::{is_object_id, malformed},
};

pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

pub(crate) const DIFF_FLAGS: [&str; 5] = [
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

#[derive(Debug)]
pub(crate) struct DiffRead<'a> {
    pub(crate) scope: Scope,
    pub(crate) path: Option<&'a str>,
    pub(crate) commit: Option<&'a str>,
    pub(crate) base: Option<&'a str>,
    pub(crate) include_uncommitted: bool,
}

pub(crate) fn diff(
    repository: &Repository,
    read: &DiffRead<'_>,
) -> Result<WorkspaceGitResult, WorkspaceGitFailure> {
    let path = read.path.map(Repository::relative_path).transpose()?;
    let pathspec = path
        .iter()
        .map(|path| format!(":(literal){path}"))
        .collect::<Vec<_>>();
    let clip =
        |command: &[&str], untracked: bool| clip(repository.root(), command, &pathspec, untracked);
    let (text, truncated) = match read.scope {
        Scope::Staged => clip(&["diff", "--cached"], false)?,
        Scope::Worktree => clip(&["diff"], true)?,
        Scope::Commit => {
            let commit = read.commit.ok_or_else(|| {
                WorkspaceGitFailure::new(
                    WorkspaceGitErrorCode::InvalidRequest,
                    "a commit diff needs a commit",
                )
            })?;
            crate::history::require_revision(commit)?;
            clip(
                &["show", "--format=", "--diff-merges=first-parent", commit],
                false,
            )?
        }
        Scope::Branch => {
            let base = BaseBranch::find(repository, read.base)?;
            let merge_base = base.merge_base(repository)?;
            let (text, truncated) = if read.include_uncommitted {
                clip(&["diff", &merge_base], true)?
            } else {
                clip(&["diff", &merge_base, "HEAD"], false)?
            };
            return Ok(WorkspaceGitResult::BranchDiff {
                base: base.name,
                merge_base,
                text,
                truncated,
            });
        }
    };
    Ok(WorkspaceGitResult::Diff { text, truncated })
}

pub fn diff_between(
    workspace: &Path,
    from: &str,
    to: &str,
    path: Option<&str>,
) -> Result<(String, bool), WorkspaceGitFailure> {
    if !is_object_id(from) || !is_object_id(to) {
        return Err(malformed());
    }
    let pathspec = path
        .iter()
        .map(|path| format!(":(literal){path}"))
        .collect::<Vec<_>>();
    clip(
        workspace,
        &["diff", "--no-renames", "--relative", from, to],
        &pathspec,
        false,
    )
}

fn clip(
    directory: &Path,
    command: &[&str],
    pathspec: &[String],
    with_untracked: bool,
) -> Result<(String, bool), WorkspaceGitFailure> {
    let mut clip = Clip::default();
    let (output, untracked) = together(
        || {
            git(command.iter().copied())
                .args(DIFF_FLAGS)
                .args(["--"])
                .args(pathspec)
                .limit(MAX_DIFF_BYTES)
                .succeed(directory)
        },
        || with_untracked.then(|| untracked(directory, pathspec)),
    );
    let output = output?;
    clip.append(&output.stdout, output.truncated);
    if let Some(untracked) = untracked.transpose()? {
        for some in untracked.chunks(AT_ONCE) {
            if clip.truncated {
                break;
            }
            for output in each(some, |path| added(directory, path)) {
                let output = output?;
                clip.append(&output.stdout, output.truncated);
            }
        }
    }
    Ok((
        String::from_utf8_lossy(&clip.text).into_owned(),
        clip.truncated,
    ))
}

fn added(directory: &Path, path: &str) -> Result<Output, WorkspaceGitFailure> {
    git(["diff", "--no-index"])
        .args(DIFF_FLAGS)
        .args(["--", "/dev/null", path])
        .limit(MAX_DIFF_BYTES)
        .run(directory)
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

fn untracked(directory: &Path, pathspec: &[String]) -> Result<Vec<String>, WorkspaceGitFailure> {
    let output = git(["ls-files", "--others", "--exclude-standard", "-z", "--"])
        .args(pathspec)
        .succeed(directory)?;
    Ok(output
        .text()?
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_owned)
        .collect())
}
