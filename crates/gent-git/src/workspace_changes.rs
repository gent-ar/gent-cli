use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use gent_types::{WorkspaceFileChange, WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::runner::git;

pub const MAX_CHANGED_FILES: usize = 500;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceChanges {
    pub files: Vec<WorkspaceFileChange>,
    pub truncated: bool,
}

pub(crate) struct ScratchIndex(pub(crate) PathBuf);

impl ScratchIndex {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(std::env::temp_dir().join(format!(
            "gent-workspace-index-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
    }
}

impl Drop for ScratchIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn snapshot_tree(workspace: &Path) -> Result<String, WorkspaceGitFailure> {
    let index = text(
        git(["rev-parse", "--path-format=absolute", "--git-path", "index"])
            .succeed(workspace)?
            .stdout,
    )?;
    let scratch = ScratchIndex::new();
    match std::fs::copy(&index, &scratch.0) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(malformed()),
    }
    git(["add", "--all"])
        .env("GIT_INDEX_FILE", &scratch.0)
        .succeed(workspace)?;
    text(
        git(["write-tree"])
            .env("GIT_INDEX_FILE", &scratch.0)
            .succeed(workspace)?
            .stdout,
    )
}

pub fn changes_since(
    workspace: &Path,
    baseline: &str,
) -> Result<WorkspaceChanges, WorkspaceGitFailure> {
    if !is_object_id(baseline) {
        return Err(malformed());
    }
    changes_between(workspace, baseline, &snapshot_tree(workspace)?)
}

pub fn changes_between(
    workspace: &Path,
    from: &str,
    to: &str,
) -> Result<WorkspaceChanges, WorkspaceGitFailure> {
    if !is_object_id(from) || !is_object_id(to) {
        return Err(malformed());
    }
    let output = git([
        "diff",
        "--numstat",
        "-z",
        "--no-renames",
        "--relative",
        from,
        to,
    ])
    .succeed(workspace)?;
    parse_numstat_z(&output.stdout)
}

fn parse_numstat_z(output: &[u8]) -> Result<WorkspaceChanges, WorkspaceGitFailure> {
    let mut files = Vec::new();
    let mut truncated = false;
    for record in output
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let record = std::str::from_utf8(record).map_err(|_| malformed())?;
        let mut fields = record.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(malformed());
        };
        if added == "-" && removed == "-" {
            continue;
        }
        if files.len() == MAX_CHANGED_FILES {
            truncated = true;
            break;
        }
        files.push(WorkspaceFileChange {
            path: path.to_owned(),
            added: added.parse().map_err(|_| malformed())?,
            removed: removed.parse().map_err(|_| malformed())?,
        });
    }
    Ok(WorkspaceChanges { files, truncated })
}

pub(crate) fn text(output: Vec<u8>) -> Result<String, WorkspaceGitFailure> {
    let value = String::from_utf8(output).map_err(|_| malformed())?;
    let value = value.trim();
    (!value.is_empty() && !value.contains('\0'))
        .then(|| value.to_owned())
        .ok_or_else(malformed)
}

pub(crate) fn malformed() -> WorkspaceGitFailure {
    WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::GitFailed,
        "git returned malformed workspace snapshot output",
    )
}

pub(crate) fn is_object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
#[path = "workspace_changes_tests.rs"]
mod tests;
