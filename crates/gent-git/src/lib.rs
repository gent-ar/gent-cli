mod branch_ops;
pub mod checkpoints;
mod classify;
mod commit_graph;
mod diff;
mod execute;
mod graph;
mod graph_cursor;
mod graph_layout;
mod graph_refs;
mod history;
mod index_ops;
mod link_guard;
mod links;
mod process_tree;
mod remote;
mod repository;
mod runner;
mod stash;
mod status;
mod stream;
mod watch;
pub mod workspace_changes;
mod workspace_repositories;
mod worktrees;

pub use commit_graph::prepare_graph;
pub use diff::MAX_DIFF_BYTES;
pub use execute::{execute, execute_local, status_of, transfer};
pub use graph::{GraphRead, MAX_GRAPH_PAGE, graph};
pub use graph_refs::refs_version;
pub use history::MAX_HISTORY_PAGE;
pub use links::{is_link, link_between};
pub use repository::{Repository, native};
pub use status::{MAX_STATUS_FILES, status};
pub use watch::changes_status;
pub use workspace_repositories::workspace_repositories;
pub use worktrees::{
    WORKTREE_CONTAINER, add_worktree, branch_slug, default_worktree_path, remove_worktree,
    require_branch_name, worktrees,
};
