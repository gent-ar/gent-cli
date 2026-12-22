use serde::{Deserialize, Serialize};

use crate::{
    WorkspaceGitBranch, WorkspaceGitCommit, WorkspaceGitGraphRefs, WorkspaceGitGraphRow,
    WorkspaceGitStashEntry, WorkspaceGitStatus, WorkspaceGitWorktree,
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceGitDiffScope {
    Worktree,
    Staged,
    Commit,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkspaceGitOperation {
    Status,
    History {
        #[serde(default)]
        revision: Option<String>,
        #[serde(default)]
        skip: u32,
        limit: u32,
    },
    CommitMessage {
        #[serde(default)]
        revision: Option<String>,
    },
    Graph {
        limit: u32,
        #[serde(default)]
        cursor: Option<String>,
        #[serde(default)]
        refs: WorkspaceGitGraphRefs,
        #[serde(default)]
        search: Option<String>,
    },
    Branches,
    Stashes,
    Worktrees,
    SubRepositories,
    Diff {
        scope: WorkspaceGitDiffScope,
        #[serde(default)]
        path: Option<String>,
        #[serde(default)]
        commit: Option<String>,
    },
    Stage {
        paths: Vec<String>,
    },
    StageAll,
    Unstage {
        paths: Vec<String>,
    },
    UnstageAll,
    Discard {
        paths: Vec<String>,
    },
    Commit {
        message: String,
        #[serde(default)]
        amend: bool,
    },
    CheckoutBranch {
        branch: String,
    },
    CheckoutCommit {
        commit: String,
    },
    CreateBranch {
        name: String,
        #[serde(default)]
        start_point: Option<String>,
        #[serde(default)]
        checkout: bool,
    },
    DeleteBranch {
        name: String,
        #[serde(default)]
        force: bool,
    },
    Merge {
        branch: String,
    },
    CherryPick {
        commit: String,
    },
    AbortOperation,
    ContinueOperation,
    StashSave {
        #[serde(default)]
        message: Option<String>,
    },
    StashApply {
        index: u32,
        hash: String,
    },
    StashPop {
        index: u32,
        hash: String,
    },
    StashDrop {
        index: u32,
        hash: String,
    },
    Fetch,
    Pull,
    Push,
    AddWorktree {
        branch: String,
        #[serde(default)]
        start_point: Option<String>,
    },
    RemoveWorktree {
        path: String,
        #[serde(default)]
        force: bool,
    },
}

impl WorkspaceGitOperation {
    #[must_use]
    pub const fn is_mutation(&self) -> bool {
        !matches!(
            self,
            Self::Status
                | Self::History { .. }
                | Self::CommitMessage { .. }
                | Self::Graph { .. }
                | Self::Branches
                | Self::Stashes
                | Self::Worktrees
                | Self::SubRepositories
                | Self::Diff { .. }
        )
    }

    #[must_use]
    pub const fn is_network(&self) -> bool {
        matches!(self, Self::Fetch | Self::Pull | Self::Push)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorkspaceGitResult {
    Status {
        status: Option<WorkspaceGitStatus>,
    },
    History {
        commits: Vec<WorkspaceGitCommit>,
        has_more: bool,
    },
    CommitMessage {
        message: String,
    },
    Graph {
        rows: Vec<WorkspaceGitGraphRow>,
        cursor: Option<String>,
        refs_version: String,
    },
    Branches {
        branches: Vec<WorkspaceGitBranch>,
    },
    Stashes {
        stashes: Vec<WorkspaceGitStashEntry>,
    },
    Worktrees {
        worktrees: Vec<WorkspaceGitWorktree>,
    },
    SubRepositories {
        paths: Vec<String>,
    },
    Diff {
        text: String,
        truncated: bool,
    },
    Applied {
        status: Option<WorkspaceGitStatus>,
    },
    WorktreeAdded {
        path: String,
        branch: String,
        status: Option<WorkspaceGitStatus>,
    },
}
