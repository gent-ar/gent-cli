use std::path::Path;

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use crate::runner::git;
use crate::workspace_changes::{
    ScratchIndex, is_object_id, malformed,
    staging::{self, Place},
    text, write_tree,
};

#[path = "restoration.rs"]
mod restoration;
pub use restoration::{Restoration, RestorePlan, plan_restore};

const REF_PREFIX: &str = "refs/gent/checkpoints/";
const EXACT: &str = "exact ";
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

#[derive(Debug)]
pub struct Staged {
    place: Place,
    index: ScratchIndex,
}

pub fn stage(workspace: &Path) -> Result<Option<Staged>, WorkspaceGitFailure> {
    let place = match Place::of(workspace) {
        Ok(place) => place,
        Err(failure) if failure.code == WorkspaceGitErrorCode::NotRepository => return Ok(None),
        Err(failure) => return Err(failure),
    };
    let index = staging::stage(&place)?;
    Ok(Some(Staged { place, index }))
}

impl Staged {
    pub fn commit(&self) -> Result<Snapshot, WorkspaceGitFailure> {
        let tree = write_tree(&self.place.root, &self.index)?;
        commit_tree(&self.place, tree, None)
    }
}

pub fn capture(workspace: &Path) -> Result<Option<Snapshot>, WorkspaceGitFailure> {
    stage(workspace)?.map(|staged| staged.commit()).transpose()
}

fn commit_tree(
    place: &Place,
    tree: String,
    exact: Option<&str>,
) -> Result<Snapshot, WorkspaceGitFailure> {
    let mut command = git([
        "commit-tree",
        "--no-gpg-sign",
        "-m",
        "Gent checkpoint",
        tree.as_str(),
    ]);
    if let Some(head) = &place.head {
        command = command.args(["-p", head]);
    }
    if let Some(exact) = exact {
        command = command.args(["-m", &format!("{EXACT}{exact}"), "-p", exact]);
    }
    for (key, value) in IDENTITY {
        command = command.env(key, value);
    }
    let commit = text(command.succeed(&place.root)?.stdout)?;
    Ok(Snapshot { tree, commit })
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

#[cfg(test)]
#[path = "checkpoints_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "restoration_tests.rs"]
mod restoration_tests;

#[cfg(test)]
#[path = "checkpoints_simultaneous_tests.rs"]
mod simultaneous_tests;
