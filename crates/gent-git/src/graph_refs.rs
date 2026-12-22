use gent_types::{
    WorkspaceGitErrorCode, WorkspaceGitFailure, WorkspaceGitGraphRef as Label,
    WorkspaceGitGraphRefKind as Kind,
};

use crate::{graph_cursor::fingerprint, repository::Repository, runner::git};

pub(crate) const DECORATIONS: &[&str] = &[
    "--decorate=full",
    "--decorate-refs=HEAD",
    "--decorate-refs=refs/heads/",
    "--decorate-refs=refs/remotes/",
    "--decorate-refs=refs/tags/",
];

pub fn refs_version(repository: &Repository) -> Result<String, WorkspaceGitFailure> {
    let (listing, head) = std::thread::scope(|scope| {
        let head = scope.spawn(|| {
            git(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).run(repository.root())
        });
        let listing = git([
            "for-each-ref",
            "--format=%(objectname) %(HEAD) %(refname)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ])
        .succeed(repository.root());
        (listing, head.join())
    });
    let head = head.map_err(|_| {
        WorkspaceGitFailure::new(WorkspaceGitErrorCode::GitFailed, "git could not be read")
    })??;
    Ok(fingerprint([listing?.text()?, head.text()?.trim()]))
}

pub(crate) fn labels(decorations: &str) -> Vec<Label> {
    let mut labels = decorations
        .split(", ")
        .flat_map(|decoration| match decoration.strip_prefix("HEAD -> ") {
            Some(branch) => vec![label("HEAD"), label(branch)],
            None => vec![label(decoration)],
        })
        .flatten()
        .collect::<Vec<_>>();
    labels.sort_by(|left, right| (left.kind, &left.name).cmp(&(right.kind, &right.name)));
    labels
}

fn label(decoration: &str) -> Option<Label> {
    let (name, kind) = if decoration == "HEAD" {
        ("HEAD", Kind::Head)
    } else if let Some(name) = decoration.strip_prefix("refs/heads/") {
        (name, Kind::LocalBranch)
    } else if let Some(name) = decoration.strip_prefix("refs/remotes/") {
        if name.ends_with("/HEAD") {
            return None;
        }
        (name, Kind::RemoteBranch)
    } else {
        (
            decoration
                .strip_prefix("tag: ")?
                .strip_prefix("refs/tags/")?,
            Kind::Tag,
        )
    };
    Some(Label {
        name: name.to_owned(),
        kind,
    })
}

#[cfg(test)]
mod tests {
    use gent_types::{WorkspaceGitGraphRef as Label, WorkspaceGitGraphRefKind as Kind};

    use super::labels;

    #[test]
    fn full_decorations_become_sorted_labels_without_remote_head_aliases() {
        let label = |name: &str, kind| Label {
            name: name.into(),
            kind,
        };
        assert_eq!(
            labels(
                "HEAD -> refs/heads/main, tag: refs/tags/v1, refs/remotes/origin/main, refs/remotes/origin/HEAD, refs/heads/a, refs/stash"
            ),
            [
                label("HEAD", Kind::Head),
                label("a", Kind::LocalBranch),
                label("main", Kind::LocalBranch),
                label("origin/main", Kind::RemoteBranch),
                label("v1", Kind::Tag),
            ]
        );
        assert_eq!(labels("HEAD"), [label("HEAD", Kind::Head)]);
        assert_eq!(labels(""), []);
    }
}
