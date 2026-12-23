use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::{base_branch::BaseBranch, diff::DIFF_FLAGS, repository::Repository, runner::git};

pub const MAX_CHANGE_BYTES: usize = 48 * 1024;
const MAX_LIST_BYTES: usize = 8 * 1024;
const MAX_COMMITS: &str = "--max-count=100";

#[derive(Clone, Copy, Debug)]
pub enum DescribedChange<'a> {
    Staged,
    LastCommitAndStaged,
    Branch { base: Option<&'a str> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangeText {
    pub commits: String,
    pub files: String,
    pub diff: String,
    pub partial: bool,
}

pub fn change_text(
    repository: &Repository,
    change: DescribedChange<'_>,
) -> Result<ChangeText, WorkspaceGitFailure> {
    let mut partial = false;
    let mut parent_missing = false;
    let mut read = |command: &[&str], limit| {
        let output = git(command.iter().copied())
            .limit(limit)
            .succeed(repository.root())?;
        partial |= output.truncated;
        Ok::<_, WorkspaceGitFailure>(whole_lines(&output.stdout, output.truncated))
    };
    let (range, commits) = match change {
        DescribedChange::Staged => (vec!["--cached".to_owned()], String::new()),
        DescribedChange::LastCommitAndStaged => {
            let message = read(&["log", "-1", "--format=%B"], MAX_LIST_BYTES)?;
            let before = before_last_commit(repository)?;
            parent_missing = before.is_none();
            let range = ["--cached".to_owned()].into_iter().chain(before);
            (range.collect(), message)
        }
        DescribedChange::Branch { base } => {
            let merge_base = BaseBranch::find(repository, base)?.merge_base(repository)?;
            let commits = format!("{merge_base}..HEAD");
            (
                vec![merge_base, "HEAD".to_owned()],
                read(
                    &["log", "--format=%s", MAX_COMMITS, &commits],
                    MAX_LIST_BYTES,
                )?,
            )
        }
    };
    let mut diff = |format: &[&str], limit| {
        let command = ["diff"]
            .into_iter()
            .chain(DIFF_FLAGS)
            .chain(format.iter().copied())
            .chain(range.iter().map(String::as_str))
            .chain(["--"])
            .collect::<Vec<_>>();
        read(&command, limit)
    };
    let files = diff(&["--name-status"], MAX_LIST_BYTES)?;
    if files.is_empty() {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::NothingToDescribe,
            "there is no change to describe",
        ));
    }
    let diff = diff(&[], MAX_CHANGE_BYTES)?;
    Ok(ChangeText {
        commits,
        files,
        diff,
        partial: partial || parent_missing,
    })
}

fn before_last_commit(repository: &Repository) -> Result<Option<String>, WorkspaceGitFailure> {
    let parent = git(["rev-parse", "--verify", "--quiet", "HEAD~1"]).run(repository.root())?;
    if parent.success {
        return crate::workspace_changes::text(parent.stdout).map(Some);
    }
    let last = git(["cat-file", "commit", "HEAD"]).succeed(repository.root())?;
    let has_parent = String::from_utf8_lossy(&last.stdout)
        .lines()
        .take_while(|line| !line.is_empty())
        .any(|line| line.starts_with("parent "));
    if has_parent {
        return Ok(None);
    }
    let empty = git(["hash-object", "-t", "tree", "--stdin"])
        .stdin(Vec::new())
        .succeed(repository.root())?;
    crate::workspace_changes::text(empty.stdout).map(Some)
}

fn whole_lines(bytes: &[u8], cut: bool) -> String {
    let end = if cut {
        bytes
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map_or(bytes.len(), |line| line + 1)
    } else {
        bytes.len()
    };
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}
