use gent_types::{
    WorkspaceGitErrorCode, WorkspaceGitFailure, WorkspaceGitFileStatus, WorkspaceGitSequence,
    WorkspaceGitStatus,
};

use crate::{repository::Repository, runner::git};

pub const MAX_STATUS_FILES: usize = 5_000;
const MAX_STATUS_BYTES: usize = 8 * 1024 * 1024;

pub fn status(repository: &Repository) -> Result<WorkspaceGitStatus, WorkspaceGitFailure> {
    let output = git([
        "status",
        "--porcelain=v2",
        "-z",
        "--branch",
        "--untracked-files=all",
    ])
    .limit(MAX_STATUS_BYTES)
    .succeed(repository.root())?;
    let mut parsed = parse(&output.stdout, output.truncated)?;
    parsed.repository_root = repository.root_text();
    parsed.operation = sequence(repository);
    Ok(parsed)
}

pub(crate) fn sequence(repository: &Repository) -> Option<WorkspaceGitSequence> {
    let git_dir = repository.git_dir();
    if git_dir.join("rebase-merge").is_dir() || git_dir.join("rebase-apply").is_dir() {
        Some(WorkspaceGitSequence::Rebase)
    } else if git_dir.join("MERGE_HEAD").is_file() {
        Some(WorkspaceGitSequence::Merge)
    } else if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        Some(WorkspaceGitSequence::CherryPick)
    } else if git_dir.join("REVERT_HEAD").is_file() {
        Some(WorkspaceGitSequence::Revert)
    } else {
        None
    }
}

pub(crate) fn parse(
    output: &[u8],
    clipped: bool,
) -> Result<WorkspaceGitStatus, WorkspaceGitFailure> {
    let mut status = WorkspaceGitStatus {
        repository_root: String::new(),
        branch: None,
        detached_head: None,
        unborn: false,
        upstream: None,
        ahead: 0,
        behind: 0,
        files: Vec::new(),
        truncated: clipped,
        operation: None,
        conflicted: Vec::new(),
    };
    let mut oid = None;
    let mut fields = output.split(|byte| *byte == 0).peekable();
    while let Some(field) = fields.next() {
        let last = fields.peek().is_none();
        if field.is_empty() {
            continue;
        }
        if clipped && last {
            break;
        }
        let record = std::str::from_utf8(field).map_err(|_| invalid())?;
        if let Some(header) = record.strip_prefix("# ") {
            apply_header(&mut status, &mut oid, header);
            continue;
        }
        if status.files.len() == MAX_STATUS_FILES {
            status.truncated = true;
            break;
        }
        let entry = match record.as_bytes()[0] {
            b'1' => changed(record, 9, None)?,
            b'2' => {
                let original = fields.next().ok_or_else(invalid)?;
                let original = std::str::from_utf8(original).map_err(|_| invalid())?;
                changed(record, 10, Some(original.to_owned()))?
            }
            b'u' => {
                let entry = changed(record, 11, None)?;
                status.conflicted.push(entry.path.clone());
                entry
            }
            b'?' => WorkspaceGitFileStatus {
                index_status: '?',
                worktree_status: '?',
                path: record.get(2..).ok_or_else(invalid)?.to_owned(),
                original_path: None,
            },
            _ => continue,
        };
        status.files.push(entry);
    }
    if status.branch.is_none() && !status.unborn {
        status.detached_head = oid;
    }
    Ok(status)
}

fn apply_header(status: &mut WorkspaceGitStatus, oid: &mut Option<String>, header: &str) {
    let (key, value) = header.split_once(' ').unwrap_or((header, ""));
    match key {
        "branch.oid" if value == "(initial)" => status.unborn = true,
        "branch.oid" => *oid = Some(value.to_owned()),
        "branch.head" if value != "(detached)" => status.branch = Some(value.to_owned()),
        "branch.upstream" => status.upstream = Some(value.to_owned()),
        "branch.ab" => {
            for part in value.split(' ') {
                if let Some(ahead) = part.strip_prefix('+') {
                    status.ahead = ahead.parse().unwrap_or(0);
                } else if let Some(behind) = part.strip_prefix('-') {
                    status.behind = behind.parse().unwrap_or(0);
                }
            }
        }
        _ => {}
    }
}

fn changed(
    record: &str,
    field_count: usize,
    original_path: Option<String>,
) -> Result<WorkspaceGitFileStatus, WorkspaceGitFailure> {
    let fields = record.splitn(field_count, ' ').collect::<Vec<_>>();
    if fields.len() != field_count {
        return Err(invalid());
    }
    let mut states = fields[1].chars();
    let (Some(index), Some(worktree)) = (states.next(), states.next()) else {
        return Err(invalid());
    };
    let path = fields[field_count - 1];
    if path.is_empty() {
        return Err(invalid());
    }
    Ok(WorkspaceGitFileStatus {
        index_status: unmodified_as_space(index),
        worktree_status: unmodified_as_space(worktree),
        path: path.to_owned(),
        original_path,
    })
}

const fn unmodified_as_space(state: char) -> char {
    if state == '.' { ' ' } else { state }
}

fn invalid() -> WorkspaceGitFailure {
    WorkspaceGitFailure::new(
        WorkspaceGitErrorCode::GitFailed,
        "git returned malformed porcelain v2 status",
    )
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn parses_headers_renames_conflicts_and_untracked_paths_with_spaces() {
        let output = b"# branch.oid 1111111111111111111111111111111111111111\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aaa aaa space name.txt\0\
2 R. N... 100644 100644 100644 aaa aaa R100 new.txt\0old.txt\0\
u UU N... 100644 100644 100644 100644 aaa bbb ccc both.txt\0\
? caf\xc3\xa9.txt\0";
        let status = parse(output, false).unwrap();
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.upstream.as_deref(), Some("origin/main"));
        assert_eq!((status.ahead, status.behind), (2, 1));
        assert_eq!(status.files.len(), 4);
        assert_eq!(status.files[0].path, "space name.txt");
        assert_eq!(status.files[0].index_status, ' ');
        assert_eq!(status.files[1].original_path.as_deref(), Some("old.txt"));
        assert_eq!(status.conflicted, vec!["both.txt".to_owned()]);
        assert_eq!(status.files[3].path, "caf\u{e9}.txt");
        assert_eq!(status.detached_head, None);
    }

    #[test]
    fn reports_unborn_and_detached_heads() {
        let unborn = parse(b"# branch.oid (initial)\0# branch.head main\0", false).unwrap();
        assert!(unborn.unborn);
        assert_eq!(unborn.branch.as_deref(), Some("main"));
        let detached = parse(b"# branch.oid abc\0# branch.head (detached)\0", false).unwrap();
        assert_eq!(detached.detached_head.as_deref(), Some("abc"));
    }

    #[test]
    fn a_clipped_listing_drops_the_partial_record_and_says_so() {
        let status = parse(b"# branch.head main\0? one.txt\0? tw", true).unwrap();
        assert!(status.truncated);
        assert_eq!(status.files.len(), 1);
    }
}
