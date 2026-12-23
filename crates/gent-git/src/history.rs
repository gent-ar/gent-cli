use gent_types::{
    WorkspaceGitBranch, WorkspaceGitCommit, WorkspaceGitErrorCode, WorkspaceGitFailure,
    WorkspaceGitStashEntry,
};

use crate::{repository::Repository, runner::git};

pub const MAX_HISTORY_PAGE: u32 = 500;

pub(crate) fn history(
    repository: &Repository,
    revision: Option<&str>,
    skip: u32,
    limit: u32,
) -> Result<(Vec<WorkspaceGitCommit>, bool), WorkspaceGitFailure> {
    let limit = limit.clamp(1, MAX_HISTORY_PAGE);
    let revision = revision.unwrap_or("HEAD");
    require_revision(revision)?;
    let read = git([
        "log".to_owned(),
        "--no-show-signature".to_owned(),
        "-z".to_owned(),
        "--format=%H%x1f%h%x1f%s%x1f%an%x1f%ae%x1f%aI".to_owned(),
        format!("--skip={skip}"),
        format!("--max-count={}", limit + 1),
        revision.to_owned(),
        "--".to_owned(),
    ])
    .succeed(repository.root());
    if read.is_err() && revision == "HEAD" && !has_commits(repository)? {
        return Ok((Vec::new(), false));
    }
    let output = read?;
    let mut commits = output
        .text()?
        .split('\0')
        .map(|record| record.trim_start_matches('\n'))
        .filter(|record| !record.is_empty())
        .map(commit)
        .collect::<Result<Vec<_>, _>>()?;
    let has_more = commits.len() > limit as usize;
    commits.truncate(limit as usize);
    Ok((commits, has_more))
}

pub(crate) fn has_commits(repository: &Repository) -> Result<bool, WorkspaceGitFailure> {
    Ok(git(["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .run(repository.root())?
        .success)
}

fn commit(record: &str) -> Result<WorkspaceGitCommit, WorkspaceGitFailure> {
    let fields = record.split('\x1f').collect::<Vec<_>>();
    let [
        hash,
        short_hash,
        subject,
        author_name,
        author_email,
        authored_at,
    ] = fields[..]
    else {
        return Err(malformed("log"));
    };
    Ok(WorkspaceGitCommit {
        hash: hash.to_owned(),
        short_hash: short_hash.to_owned(),
        subject: subject.to_owned(),
        author_name: author_name.to_owned(),
        author_email: author_email.to_owned(),
        authored_at: authored_at.to_owned(),
    })
}

pub(crate) fn branches(
    repository: &Repository,
) -> Result<Vec<WorkspaceGitBranch>, WorkspaceGitFailure> {
    let output = git([
        "for-each-ref",
        "--format=%(refname)%00%(HEAD)%00%(upstream:short)%00%(upstream:track,nobracket)",
        "refs/heads",
        "refs/remotes",
    ])
    .succeed(repository.root())?;
    output
        .text()?
        .lines()
        .filter(|line| !line.is_empty())
        .filter_map(|line| branch(line).transpose())
        .collect()
}

fn branch(line: &str) -> Result<Option<WorkspaceGitBranch>, WorkspaceGitFailure> {
    let fields = line.split('\0').collect::<Vec<_>>();
    let [reference, head, upstream, track] = fields[..] else {
        return Err(malformed("for-each-ref"));
    };
    let (name, is_remote) = if let Some(name) = reference.strip_prefix("refs/heads/") {
        (name, false)
    } else if let Some(name) = reference.strip_prefix("refs/remotes/") {
        if name.ends_with("/HEAD") {
            return Ok(None);
        }
        (name, true)
    } else {
        return Ok(None);
    };
    Ok(Some(WorkspaceGitBranch {
        name: name.to_owned(),
        is_remote,
        is_current: head == "*",
        upstream: (!upstream.is_empty()).then(|| upstream.to_owned()),
        ahead: tracking(track, "ahead"),
        behind: tracking(track, "behind"),
    }))
}

fn tracking(track: &str, label: &str) -> u32 {
    track
        .split(',')
        .filter_map(|part| part.trim().strip_prefix(label))
        .find_map(|count| count.trim().parse().ok())
        .unwrap_or(0)
}

pub(crate) fn stashes(
    repository: &Repository,
) -> Result<Vec<WorkspaceGitStashEntry>, WorkspaceGitFailure> {
    let output =
        git(["stash", "list", "-z", "--format=%gd%x1f%H%x1f%gs"]).succeed(repository.root())?;
    output
        .text()?
        .split('\0')
        .map(|record| record.trim_start_matches('\n'))
        .filter(|record| !record.is_empty())
        .map(|record| {
            let mut fields = record.splitn(3, '\x1f');
            let (Some(selector), Some(hash), Some(message)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(malformed("stash"));
            };
            let index = selector
                .strip_prefix("stash@{")
                .and_then(|value| value.strip_suffix('}'))
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| malformed("stash"))?;
            Ok(WorkspaceGitStashEntry {
                index,
                hash: hash.to_owned(),
                message: message.to_owned(),
            })
        })
        .collect()
}

pub(crate) fn require_revision(revision: &str) -> Result<(), WorkspaceGitFailure> {
    if revision.is_empty()
        || revision.starts_with('-')
        || revision.len() > 1024
        || revision
            .chars()
            .any(|value| value.is_control() || value == ' ')
    {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::InvalidRequest,
            format!("{revision:?} is not a valid revision"),
        ));
    }
    Ok(())
}

fn malformed(source: &str) -> WorkspaceGitFailure {
    WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::GitFailed,
        format!("git returned malformed {source} output"),
    )
}

pub(crate) fn commit_message(
    repository: &Repository,
    revision: Option<&str>,
) -> Result<String, WorkspaceGitFailure> {
    let revision = revision.unwrap_or("HEAD");
    require_revision(revision)?;
    let read =
        git(["show", "--no-patch", "--format=%B", revision, "--"]).succeed(repository.root());
    if read.is_err() && revision == "HEAD" && !has_commits(repository)? {
        return Err(WorkspaceGitFailure::new(
            WorkspaceGitErrorCode::InvalidRequest,
            "there is no commit yet",
        ));
    }
    Ok(read?.text()?.trim_end_matches('\n').to_owned())
}
