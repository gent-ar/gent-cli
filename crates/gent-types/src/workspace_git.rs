use serde::{Deserialize, Serialize};

#[path = "workspace_git_graph.rs"]
mod graph;
pub use graph::*;
#[path = "workspace_path.rs"]
mod path;
pub use path::*;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGitFileStatus {
    pub index_status: char,
    pub worktree_status: char,
    pub path: String,
    pub original_path: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceGitSequence {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGitStatus {
    pub repository_root: String,
    pub branch: Option<String>,
    pub detached_head: Option<String>,
    pub unborn: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    pub files: Vec<WorkspaceGitFileStatus>,
    pub truncated: bool,
    pub operation: Option<WorkspaceGitSequence>,
    pub conflicted: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGitCommit {
    pub hash: String,
    pub short_hash: String,
    pub subject: String,
    pub author_name: String,
    pub author_email: String,
    pub authored_at: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGitBranch {
    pub name: String,
    pub is_remote: bool,
    pub is_current: bool,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGitStashEntry {
    pub index: u32,
    pub hash: String,
    pub message: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceGitWorktree {
    pub path: String,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub is_main: bool,
    pub is_detached: bool,
    pub is_locked: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceGitErrorCode {
    NotRepository,
    InvalidPath,
    InvalidRequest,
    GitUnavailable,
    TimedOut,
    Conflict,
    BranchNotMerged,
    BranchExists,
    WorktreeDirty,
    WorktreeExists,
    WorktreeInUse,
    LinkInPath,
    NothingToCommit,
    NoRemote,
    NoUpstream,
    PushRejected,
    AuthenticationFailed,
    LocalChangesOverwritten,
    NoOperationInProgress,
    StashChanged,
    GraphChanged,
    GitFailed,
}

impl WorkspaceGitErrorCode {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotRepository => "notRepository",
            Self::InvalidPath => "invalidPath",
            Self::InvalidRequest => "invalidRequest",
            Self::GitUnavailable => "gitUnavailable",
            Self::TimedOut => "timedOut",
            Self::Conflict => "conflict",
            Self::BranchNotMerged => "branchNotMerged",
            Self::BranchExists => "branchExists",
            Self::WorktreeDirty => "worktreeDirty",
            Self::WorktreeExists => "worktreeExists",
            Self::WorktreeInUse => "worktreeInUse",
            Self::LinkInPath => "linkInPath",
            Self::NothingToCommit => "nothingToCommit",
            Self::NoRemote => "noRemote",
            Self::NoUpstream => "noUpstream",
            Self::PushRejected => "pushRejected",
            Self::AuthenticationFailed => "authenticationFailed",
            Self::LocalChangesOverwritten => "localChangesOverwritten",
            Self::NoOperationInProgress => "noOperationInProgress",
            Self::StashChanged => "stashChanged",
            Self::GraphChanged => "graphChanged",
            Self::GitFailed => "gitFailed",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{message}")]
pub struct WorkspaceGitFailure {
    pub code: WorkspaceGitErrorCode,
    pub message: String,
}

impl WorkspaceGitFailure {
    #[must_use]
    pub fn new(code: WorkspaceGitErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::WorkspaceGitErrorCode as Code;

    #[test]
    fn every_error_code_names_itself_as_it_serializes() {
        for code in [
            Code::NotRepository,
            Code::InvalidPath,
            Code::InvalidRequest,
            Code::GitUnavailable,
            Code::TimedOut,
            Code::Conflict,
            Code::BranchNotMerged,
            Code::BranchExists,
            Code::WorktreeDirty,
            Code::WorktreeExists,
            Code::WorktreeInUse,
            Code::LinkInPath,
            Code::NothingToCommit,
            Code::NoRemote,
            Code::NoUpstream,
            Code::PushRejected,
            Code::AuthenticationFailed,
            Code::LocalChangesOverwritten,
            Code::NoOperationInProgress,
            Code::StashChanged,
            Code::GraphChanged,
            Code::GitFailed,
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), code.as_str());
        }
    }
}
