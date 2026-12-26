use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use gent_types::WorkspaceGitFailure;

use super::{ScratchIndex, malformed};
use crate::{links::is_link, runner::git, stream::records};

#[derive(Debug)]
pub(crate) struct Place {
    pub(crate) root: PathBuf,
    pub(crate) git_directory: PathBuf,
    pub(crate) prefix: String,
    pub(crate) head: Option<String>,
    index: PathBuf,
}

impl Place {
    pub(crate) fn of(workspace: &Path) -> Result<Self, WorkspaceGitFailure> {
        let output = git([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--absolute-git-dir",
            "--git-path",
            "index",
            "--show-prefix",
            "--revs-only",
            "HEAD^{commit}",
        ])
        .succeed(workspace)?;
        let mut lines = output.text()?.lines();
        let mut path = || lines.next().map(PathBuf::from).ok_or_else(malformed);
        Ok(Self {
            root: path()?,
            git_directory: path()?,
            index: path()?,
            prefix: lines.next().unwrap_or_default().to_owned(),
            head: lines.next().map(str::to_owned),
        })
    }
}

pub(crate) fn stage(place: &Place) -> Result<ScratchIndex, WorkspaceGitFailure> {
    let scratch = ScratchIndex::new();
    match std::fs::copy(&place.index, &scratch.0) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(malformed()),
    }
    let add = |scope| {
        git(["add", "--sparse", scope])
            .env("GIT_INDEX_FILE", &scratch.0)
            .succeed(&place.root)
    };
    add("--all")?;
    let corrections = corrections(place, &scratch)?;
    if !corrections.is_empty() {
        git(["update-index", "-z", "--index-info"])
            .env("GIT_INDEX_FILE", &scratch.0)
            .stdin(corrections)
            .succeed(&place.root)?;
        add("--update")?;
    }
    Ok(scratch)
}

fn corrections(place: &Place, scratch: &ScratchIndex) -> Result<Vec<u8>, WorkspaceGitFailure> {
    let mut links = HashMap::new();
    let mut corrections = Vec::new();
    records(
        git(["ls-files", "-v", "--stage", "-z"]).env("GIT_INDEX_FILE", &scratch.0),
        &place.root,
        |record| {
            let Some((tag, entry)) = std::str::from_utf8(record)
                .ok()
                .and_then(|record| record.split_once(' '))
            else {
                return true;
            };
            let Some((object, path)) = entry.split_once('\t') else {
                return true;
            };
            let behind_link = cfg!(windows)
                && Path::new(path)
                    .parent()
                    .is_some_and(|parent| redirected(&place.root, parent, &mut links));
            if behind_link {
                let mode = object.split(' ').next().unwrap_or_default();
                let removed = object.replacen(mode, "0", 1);
                corrections.extend_from_slice(format!("{removed}\t{path}\0").as_bytes());
            } else if tag != "H" && std::fs::symlink_metadata(place.root.join(path)).is_ok() {
                corrections.extend_from_slice(format!("{entry}\0").as_bytes());
            }
            true
        },
    )?;
    Ok(corrections)
}

fn redirected(root: &Path, directory: &Path, known: &mut HashMap<PathBuf, bool>) -> bool {
    if directory.as_os_str().is_empty() {
        return false;
    }
    if let Some(found) = known.get(directory) {
        return *found;
    }
    let found = directory
        .parent()
        .is_some_and(|parent| redirected(root, parent, known))
        || is_link(&root.join(directory));
    known.insert(directory.to_owned(), found);
    found
}
