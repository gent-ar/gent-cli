use std::path::Path;

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::runner::git;
use crate::workspace_changes::{ScratchIndex, is_object_id, malformed, snapshot_tree, text};

const REF_PREFIX: &str = "refs/gent/checkpoints/";
const GITLINK_MODE: &str = "160000";
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "Gent"),
    ("GIT_AUTHOR_EMAIL", "checkpoints@gent.invalid"),
    ("GIT_COMMITTER_NAME", "Gent"),
    ("GIT_COMMITTER_EMAIL", "checkpoints@gent.invalid"),
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub tree: String,
    pub commit: String,
}

pub fn capture(workspace: &Path) -> Result<Option<Snapshot>, WorkspaceGitFailure> {
    let tree = match snapshot_tree(workspace) {
        Ok(tree) => tree,
        Err(failure) if failure.code == WorkspaceGitErrorCode::NotRepository => return Ok(None),
        Err(failure) => return Err(failure),
    };
    let head = git(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).run(workspace)?;
    let mut command = git([
        "commit-tree",
        "--no-gpg-sign",
        "-m",
        "Gent checkpoint",
        tree.as_str(),
    ]);
    if head.success {
        command = command.args(["-p".to_owned(), text(head.stdout)?]);
    }
    for (key, value) in IDENTITY {
        command = command.env(key, value);
    }
    let commit = text(command.succeed(workspace)?.stdout)?;
    Ok(Some(Snapshot { tree, commit }))
}

pub fn keep(
    workspace: &Path,
    checkpoint_id: &str,
    commit: &str,
) -> Result<(), WorkspaceGitFailure> {
    if !is_object_id(commit) {
        return Err(malformed());
    }
    let name = reference(checkpoint_id)?;
    git(["update-ref", name.as_str(), commit]).succeed(workspace)?;
    Ok(())
}

pub fn discard(workspace: &Path, checkpoint_id: &str) -> Result<(), WorkspaceGitFailure> {
    let name = reference(checkpoint_id)?;
    git(["update-ref", "-d", name.as_str()]).succeed(workspace)?;
    Ok(())
}

pub fn restore(workspace: &Path, commit: &str) -> Result<Option<Vec<String>>, WorkspaceGitFailure> {
    if !is_object_id(commit) {
        return Err(malformed());
    }
    let object = format!("{commit}^{{commit}}");
    let present = git(["cat-file", "-e", object.as_str()]).run(workspace)?;
    if !present.success {
        return Ok(None);
    }
    let current = snapshot_tree(workspace)?;
    let raw = git([
        "diff",
        "--raw",
        "-z",
        "--no-renames",
        "--relative",
        current.as_str(),
        commit,
    ])
    .succeed(workspace)?;
    let (removed, written) = parse_raw_z(&raw.stdout)?;
    for path in &removed {
        remove(workspace, path)?;
    }
    if !written.is_empty() {
        let scratch = ScratchIndex::new();
        git(["read-tree", commit])
            .env("GIT_INDEX_FILE", &scratch.0)
            .succeed(workspace)?;
        let paths = written.iter().fold(Vec::new(), |mut bytes, path| {
            bytes.extend_from_slice(path.as_bytes());
            bytes.push(0);
            bytes
        });
        git(["checkout-index", "--force", "-z", "--stdin"])
            .env("GIT_INDEX_FILE", &scratch.0)
            .stdin(paths)
            .succeed(workspace)?;
    }
    let mut paths = [removed, written].concat();
    paths.sort();
    Ok(Some(paths))
}

fn reference(checkpoint_id: &str) -> Result<String, WorkspaceGitFailure> {
    let valid = !checkpoint_id.is_empty()
        && checkpoint_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    valid
        .then(|| format!("{REF_PREFIX}{checkpoint_id}"))
        .ok_or_else(|| {
            WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::InvalidRequest,
                "checkpoint id is not a valid reference name",
            )
        })
}

fn parse_raw_z(output: &[u8]) -> Result<(Vec<String>, Vec<String>), WorkspaceGitFailure> {
    let mut fields = output.split(|byte| *byte == 0);
    let (mut removed, mut written) = (Vec::new(), Vec::new());
    while let Some(header) = fields.next().filter(|header| !header.is_empty()) {
        let header = std::str::from_utf8(header).map_err(|_| malformed())?;
        let path = fields
            .next()
            .and_then(|path| std::str::from_utf8(path).ok())
            .filter(|path| !path.is_empty())
            .ok_or_else(malformed)?;
        let parts: Vec<&str> = header.trim_start_matches(':').split(' ').collect();
        let [source_mode, target_mode, _, _, status] = parts[..] else {
            return Err(malformed());
        };
        if source_mode == GITLINK_MODE || target_mode == GITLINK_MODE {
            continue;
        }
        if status == "D" {
            removed.push(path.to_owned());
        } else {
            written.push(path.to_owned());
        }
    }
    Ok((removed, written))
}

fn remove(workspace: &Path, relative: &str) -> Result<(), WorkspaceGitFailure> {
    let path = workspace.join(relative);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(WorkspaceGitFailure::new(
                WorkspaceGitErrorCode::GitFailed,
                format!("could not remove {relative}: {error}"),
            ));
        }
    }
    let mut parent = path.parent();
    while let Some(directory) = parent.filter(|directory| *directory != workspace) {
        if std::fs::remove_dir(directory).is_err() {
            break;
        }
        parent = directory.parent();
    }
    Ok(())
}

#[cfg(test)]
#[path = "checkpoints_tests.rs"]
mod tests;
