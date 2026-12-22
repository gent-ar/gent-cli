mod branch_ops;
pub mod checkpoints;
mod classify;
mod diff;
mod execute;
mod history;
mod index_ops;
mod process_tree;
mod remote;
mod repository;
mod runner;
mod stash;
mod status;
mod watch;
pub mod workspace_changes;
mod workspace_repositories;
mod worktrees;

pub use diff::MAX_DIFF_BYTES;
pub use execute::{execute, execute_local, status_of, transfer};
pub use history::MAX_HISTORY_PAGE;
pub use repository::{Repository, native};
pub use status::{MAX_STATUS_FILES, status};
pub use watch::changes_status;
pub use workspace_repositories::workspace_repositories;
pub use worktrees::{
    WORKTREE_CONTAINER, add_worktree, branch_slug, default_worktree_path, remove_worktree,
    require_branch_name, worktrees,
};
