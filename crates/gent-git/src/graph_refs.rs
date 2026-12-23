use gent_types::{
    WorkspaceGitFailure, WorkspaceGitGraphRef as Label, WorkspaceGitGraphRefKind as Kind,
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
    let listing = git([
        "for-each-ref",
        "--format=%(objectname) %(HEAD) %(refname)",
        "refs/heads",
        "refs/remotes",
        "refs/tags",
    ])
    .succeed(repository.root())?;
    let listing = listing.text()?;
    if let Some(head) = checked_out(listing) {
        return Ok(fingerprint([listing, head]));
    }
    let detached =
        git(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).run(repository.root())?;
    Ok(fingerprint([listing, detached.text()?.trim()]))
}

fn checked_out(listing: &str) -> Option<&str> {
    listing
        .lines()
        .find_map(|line| line.split_once(" * ").map(|(object, _)| object))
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

    use super::{checked_out, labels};

    #[test]
    fn the_checked_out_branch_names_the_head_commit_and_a_detached_head_does_not() {
        let listing = "a1   refs/heads/a\nb2 * refs/heads/main\nc3   refs/tags/v1\n";
        assert_eq!(checked_out(listing), Some("b2"));
        assert_eq!(checked_out("a1   refs/heads/a\n"), None);
        assert_eq!(checked_out(""), None);
    }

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
