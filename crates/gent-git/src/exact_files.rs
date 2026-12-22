use std::{collections::BTreeMap, path::Path};

use gent_types::WorkspaceGitFailure;

use super::super::{Snapshot, commit_tree};
use super::disk_entry::{Entry, entry, reproduced};
use super::tree_files::TreeFiles;
use super::{names, nul_separated};
use crate::runner::git;
use crate::workspace_changes::{ScratchIndex, malformed, staging::Place, write_tree};

pub(super) fn keep(
    place: &Place,
    tree: &str,
    modes: &BTreeMap<String, String>,
    into: &Path,
) -> Result<Option<Snapshot>, WorkspaceGitFailure> {
    let paths: Vec<String> = modes.keys().cloned().collect();
    TreeFiles::of(place, tree, None)?.write(place, &paths, into);
    let altered = unfiltered(
        place,
        paths
            .into_iter()
            .filter(|path| {
                entry(&place.root, path) == Entry::File
                    && !reproduced(&place.root, path, Some(into))
            })
            .collect(),
    )?;
    if altered.is_empty() {
        return Ok(None);
    }
    let exact = commit(place, modes, &altered)?;
    TreeFiles::of(place, tree, Some(&exact.commit))?.write(place, &altered, into);
    Ok(Some(exact))
}

fn unfiltered(place: &Place, paths: Vec<String>) -> Result<Vec<String>, WorkspaceGitFailure> {
    if paths.is_empty() {
        return Ok(paths);
    }
    let attributes = git(["check-attr", "-z", "--stdin", "filter"])
        .stdin(nul_separated(&paths))
        .succeed(&place.root)?;
    let fields = names(&attributes.stdout)?;
    let (records, []) = fields.as_chunks::<3>() else {
        return Err(malformed());
    };
    Ok(records
        .iter()
        .filter(|[_, _, filter]| matches!(filter.as_str(), "unspecified" | "unset"))
        .map(|[path, _, _]| path.clone())
        .collect())
}

fn commit(
    place: &Place,
    modes: &BTreeMap<String, String>,
    paths: &[String],
) -> Result<Snapshot, WorkspaceGitFailure> {
    let written = git(["hash-object", "-w", "--no-filters", "--stdin-paths"])
        .stdin(paths.iter().map(|path| quoted(path)).collect::<String>())
        .succeed(&place.root)?;
    let objects: Vec<&str> = written.text()?.lines().collect();
    if objects.len() != paths.len() {
        return Err(malformed());
    }
    let entries: Vec<String> = paths
        .iter()
        .zip(objects)
        .map(|(path, object)| format!("{} {object}\t{path}\0", modes[path]))
        .collect();
    let scratch = ScratchIndex::new();
    git(["update-index", "-z", "--index-info"])
        .env("GIT_INDEX_FILE", &scratch.0)
        .stdin(entries.concat())
        .succeed(&place.root)?;
    commit_tree(&place.root, write_tree(&place.root, &scratch)?, None)
}

fn quoted(path: &str) -> String {
    let escaped = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("\"{escaped}\"\n")
}
