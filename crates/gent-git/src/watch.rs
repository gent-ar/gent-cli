use std::{
    collections::BTreeSet,
    path::{Component, Path},
};

use gent_types::WorkspaceGitFailure;

use crate::{repository::Repository, runner::git};

const IGNORE_BATCH: usize = 4_096;

const GIT_STATE: &[&str] = &[
    "HEAD",
    "index",
    "packed-refs",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "refs",
    "rebase-merge",
    "rebase-apply",
];

pub fn changes_status(
    repository: &Repository,
    paths: &[&Path],
) -> Result<bool, WorkspaceGitFailure> {
    let mut worktree = BTreeSet::new();
    for path in paths {
        if let Some(inside) = git_relative(repository, path) {
            if git_state(inside) {
                return Ok(true);
            }
            continue;
        }
        let Ok(relative) = path.strip_prefix(repository.root()) else {
            continue;
        };
        if !relative.as_os_str().is_empty() {
            worktree.insert((
                relative.to_string_lossy().replace('\\', "/"),
                !path.exists(),
            ));
        }
    }
    let worktree = worktree.into_iter().collect::<Vec<_>>();
    for batch in worktree.chunks(IGNORE_BATCH) {
        if !all_ignored(repository, batch)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn all_ignored(
    repository: &Repository,
    batch: &[(String, bool)],
) -> Result<bool, WorkspaceGitFailure> {
    let mut input = Vec::new();
    for (path, gone) in batch {
        input.extend_from_slice(path.as_bytes());
        input.push(0);
        if *gone {
            input.extend_from_slice(path.as_bytes());
            input.extend_from_slice(b"/\0");
        }
    }
    let output = git(["check-ignore", "-z", "--stdin"])
        .stdin(input)
        .run(repository.root())?;
    if !output.stderr.is_empty() {
        return Ok(false);
    }
    let ignored = output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty())
        .map(|field| {
            String::from_utf8_lossy(field)
                .trim_end_matches('/')
                .to_owned()
        })
        .collect::<BTreeSet<_>>();
    Ok(batch.iter().all(|(path, _)| ignored.contains(path)))
}

fn git_relative<'a>(repository: &Repository, path: &'a Path) -> Option<&'a Path> {
    [repository.git_dir(), repository.common_dir()]
        .into_iter()
        .find_map(|directory| path.strip_prefix(directory).ok())
}

fn git_state(inside: &Path) -> bool {
    let Some(Component::Normal(first)) = inside.components().next() else {
        return false;
    };
    let first = first.to_string_lossy();
    !inside.to_string_lossy().ends_with(".lock") && GIT_STATE.contains(&first.as_ref())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::git_state;

    #[test]
    fn only_state_that_status_reads_counts_as_a_git_change() {
        for changed in [
            "HEAD",
            "index",
            "refs/heads/main",
            "MERGE_HEAD",
            "rebase-merge/done",
        ] {
            assert!(git_state(Path::new(changed)), "{changed}");
        }
        for unchanged in [
            "objects/ab/cdef",
            "index.lock",
            "logs/HEAD",
            "FETCH_HEAD",
            "refs/heads/main.lock",
        ] {
            assert!(!git_state(Path::new(unchanged)), "{unchanged}");
        }
    }
}
