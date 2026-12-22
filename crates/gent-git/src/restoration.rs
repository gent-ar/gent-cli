use std::{collections::BTreeMap, path::Path};

use gent_types::{WorkspaceGitErrorCode, WorkspaceGitFailure};

use super::{EXACT, Snapshot, commit_tree};
use crate::runner::git;
use crate::workspace_changes::{
    ScratchIndex, is_object_id, malformed,
    staging::{Place, stage},
    write_tree,
};
use disk_entry::{Entry, entry, remove, replace, reproduced};
use tree_files::TreeFiles;

#[path = "disk_entry.rs"]
mod disk_entry;
#[path = "exact_files.rs"]
mod exact_files;
#[path = "tree_files.rs"]
mod tree_files;

const GITLINK_MODE: &str = "160000";
const KEPT: &str = "k";
const ATTRIBUTES: &str = ".gitattributes";

#[derive(Debug)]
pub struct RestorePlan {
    pub before: Snapshot,
    pub exact_tree: Option<String>,
    place: Place,
    staging: tempfile::TempDir,
    kept: BTreeMap<String, String>,
    target: TreeFiles,
    removed: Vec<String>,
    written: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Restoration {
    pub restored: Vec<String>,
    pub unrestored: Vec<String>,
}

#[derive(Debug, Default)]
struct Changes {
    kept: BTreeMap<String, String>,
    removed: Vec<String>,
    written: Vec<String>,
}

pub fn plan_restore(
    workspace: &Path,
    commit: &str,
) -> Result<Option<RestorePlan>, WorkspaceGitFailure> {
    if !is_object_id(commit) {
        return Err(malformed());
    }
    let recorded = git(["cat-file", "commit", commit]).run(workspace)?;
    if !recorded.success {
        return Ok(None);
    }
    let exact = recorded
        .text()?
        .lines()
        .last()
        .and_then(|line| line.strip_prefix(EXACT));
    let place = Place::of(workspace)?;
    let target = TreeFiles::of(&place, commit, exact)?;
    let scratch = stage(&place)?;
    let staged = differences(&place, &write_tree(workspace, &scratch)?, commit)?;
    let on_disk: Vec<String> = staged
        .written
        .into_iter()
        .filter(|path| !staged.kept.contains_key(path))
        .filter(|path| match entry(&place.root, path) {
            Entry::File => true,
            Entry::Link(_) => !(cfg!(windows) && place.root.join(path).is_dir()),
            Entry::Missing | Entry::Occupied => false,
        })
        .collect();
    git(["update-index", "--add", "--replace", "-z", "--stdin"])
        .env("GIT_INDEX_FILE", &scratch.0)
        .stdin(nul_separated(&on_disk))
        .succeed(&place.root)?;
    let tree = write_tree(workspace, &scratch)?;
    let changes = differences(&place, &tree, commit)?;
    let ignored_then = ignored_at(&place, commit, &changes.removed)?;
    let staging = tempfile::Builder::new()
        .prefix("gent-")
        .tempdir_in(&place.git_directory)
        .map_err(|error| unreadable(&error))?;
    let exact = exact_files::keep(&place, &tree, &changes.kept, &staging.path().join(KEPT))?;
    Ok(Some(RestorePlan {
        before: commit_tree(
            workspace,
            tree,
            exact.as_ref().map(|exact| exact.commit.as_str()),
        )?,
        exact_tree: exact.map(|exact| exact.tree),
        place,
        staging,
        kept: changes.kept,
        target,
        removed: changes
            .removed
            .into_iter()
            .filter(|path| !ignored_then.contains(path))
            .collect(),
        written: changes.written,
    }))
}

impl RestorePlan {
    pub fn apply(self) -> Restoration {
        let mut restoration = Restoration::default();
        for path in &self.removed {
            let removed = self.reproduced(path) && remove(&self.place, path).is_ok();
            self.report(&mut restoration, path, removed);
        }
        let (attributes, governed): (Vec<_>, Vec<_>) =
            self.written.iter().cloned().partition(|path| {
                Path::new(path)
                    .file_name()
                    .is_some_and(|name| name == ATTRIBUTES)
            });
        for (name, paths) in [("a", attributes), ("g", governed)] {
            let staged = self.staging.path().join(name);
            self.target.write(&self.place, &paths, &staged);
            for path in &paths {
                let written = std::fs::symlink_metadata(staged.join(path)).is_ok()
                    && self.reproduced(path)
                    && replace(&staged.join(path), &self.place.root.join(path)).is_ok();
                self.report(&mut restoration, path, written);
            }
        }
        restoration.restored.sort();
        restoration.unrestored.sort();
        restoration
    }

    fn reproduced(&self, path: &str) -> bool {
        let kept = self.staging.path().join(KEPT);
        let kept = self.kept.contains_key(path).then_some(kept);
        reproduced(&self.place.root, path, kept.as_deref())
    }

    fn report(&self, restoration: &mut Restoration, path: &str, done: bool) {
        let path = path.strip_prefix(&self.place.prefix).unwrap_or(path);
        if done {
            &mut restoration.restored
        } else {
            &mut restoration.unrestored
        }
        .push(path.to_owned());
    }
}

fn differences(place: &Place, from: &str, to: &str) -> Result<Changes, WorkspaceGitFailure> {
    let raw = git([
        "diff",
        "--raw",
        "-z",
        "--no-renames",
        "--relative",
        from,
        to,
    ])
    .succeed(&place.root.join(&place.prefix))?;
    parse_raw_z(&raw.stdout, &place.prefix)
}

fn unreadable(error: &std::io::Error) -> WorkspaceGitFailure {
    WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::GitFailed,
        format!("a restore could not be staged: {error}"),
    )
}

fn ignored_at(
    place: &Place,
    commit: &str,
    paths: &[String],
) -> Result<Vec<String>, WorkspaceGitFailure> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let scratch = ScratchIndex::new();
    git(["read-tree", commit])
        .env("GIT_INDEX_FILE", &scratch.0)
        .succeed(&place.root)?;
    let rules = git(["ls-files", "-z", "--", ":(glob)**/.gitignore"])
        .env("GIT_INDEX_FILE", &scratch.0)
        .succeed(&place.root)?;
    let extracted = tempfile::tempdir().map_err(|error| unreadable(&error))?;
    git([
        "checkout-index".to_owned(),
        format!("--prefix={}/", extracted.path().display()),
        "-z".to_owned(),
        "--stdin".to_owned(),
    ])
    .env("GIT_INDEX_FILE", &scratch.0)
    .stdin(rules.stdout)
    .succeed(&place.root)?;
    let ignored = git([
        "check-ignore".to_owned(),
        "--no-index".to_owned(),
        "-z".to_owned(),
        "--stdin".to_owned(),
    ])
    .env("GIT_DIR", &place.git_directory)
    .env("GIT_WORK_TREE", extracted.path())
    .stdin(nul_separated(paths))
    .run(extracted.path())?;
    if !ignored.success && !ignored.stderr.is_empty() {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::GitFailed,
            format!("ignore rules could not be read: {}", ignored.stderr),
        ));
    }
    names(&ignored.stdout)
}

fn nul_separated(paths: &[String]) -> Vec<u8> {
    paths
        .iter()
        .flat_map(|path| path.bytes().chain(std::iter::once(0)))
        .collect()
}

fn names(output: &[u8]) -> Result<Vec<String>, WorkspaceGitFailure> {
    output
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8(name.to_vec()).map_err(|_| malformed()))
        .collect()
}

fn parse_raw_z(output: &[u8], prefix: &str) -> Result<Changes, WorkspaceGitFailure> {
    let mut fields = output.split(|byte| *byte == 0);
    let mut changes = Changes::default();
    while let Some(header) = fields.next().filter(|header| !header.is_empty()) {
        let header = std::str::from_utf8(header).map_err(|_| malformed())?;
        let path = fields
            .next()
            .and_then(|path| std::str::from_utf8(path).ok())
            .filter(|path| !path.is_empty())
            .map(|path| format!("{prefix}{path}"))
            .ok_or_else(malformed)?;
        let parts: Vec<&str> = header.trim_start_matches(':').split(' ').collect();
        let [source_mode, target_mode, _, _, status] = parts[..] else {
            return Err(malformed());
        };
        if source_mode == GITLINK_MODE || target_mode == GITLINK_MODE {
            continue;
        }
        if status != "A" {
            changes.kept.insert(path.clone(), source_mode.to_owned());
        }
        if status == "D" {
            changes.removed.push(path);
        } else {
            changes.written.push(path);
        }
    }
    Ok(changes)
}
