use std::path::Path;

use gent_git::Repository;
use gent_protocol::WorkspaceGitFrame;
use gent_types::{
    AgentChatConversationWorktree, WorkspaceGitFailure, WorkspaceGitOperation, WorkspaceGitResult,
    WorkspaceGitStatus,
};

use gent_ports::{Ledger, OpenTurnLedger, WorkspaceLedger};
use gent_runtime::Coordinator;

use crate::{
    agent_chat_intent_error::AgentChatIntentError,
    workspace_git_gate,
    workspace_identity::{CanonicalWorkspace, require_directory},
};

pub(crate) fn rejected(error: impl std::fmt::Display) -> AgentChatIntentError {
    AgentChatIntentError::coded("workspaceGitRejected", &error.to_string())
}

pub(crate) fn exchange<L>(
    coordinator: &Coordinator<L>,
    open_turns: &dyn OpenTurnLedger,
    frame: WorkspaceGitFrame,
) -> Result<WorkspaceGitFrame, AgentChatIntentError>
where
    L: Ledger + WorkspaceLedger,
{
    let (request_id, directory, operation) = match frame {
        WorkspaceGitFrame::GitRequest {
            request_id,
            directory,
            operation,
        } => (request_id, directory, operation),
        WorkspaceGitFrame::ResolveRequest {
            request_id,
            workspace_path,
        } => return resolve(coordinator, request_id, &workspace_path),
        WorkspaceGitFrame::ResolveIdRequest {
            request_id,
            workspace_id,
        } => {
            let record = coordinator
                .workspace(&workspace_id)
                .map_err(rejected)?
                .ok_or_else(|| {
                    AgentChatIntentError::coded("workspaceNotFound", "workspace was not found")
                })?;
            return Ok(WorkspaceGitFrame::Resolved {
                request_id,
                workspace_id: record.workspace_id,
                canonical_path: record.canonical_path,
            });
        }
        _ => {
            return Err(rejected(
                "only gitRequest, resolveRequest and resolveIdRequest frames are answered",
            ));
        }
    };
    let answer = answer(open_turns, Path::new(&directory), &operation);
    Ok(reply(request_id, directory, answer))
}

pub(crate) fn reply(request_id: String, directory: String, answer: Answer) -> WorkspaceGitFrame {
    match answer {
        Answer::Reply(result) => WorkspaceGitFrame::GitReply {
            request_id,
            directory,
            result,
        },
        Answer::Failed(failure, status) => WorkspaceGitFrame::GitFailed {
            request_id,
            directory,
            code: failure.code,
            message: failure.message,
            status,
        },
    }
}

pub(crate) enum Answer {
    Reply(WorkspaceGitResult),
    Failed(WorkspaceGitFailure, Option<WorkspaceGitStatus>),
}

impl From<Result<WorkspaceGitResult, WorkspaceGitFailure>> for Answer {
    fn from(read: Result<WorkspaceGitResult, WorkspaceGitFailure>) -> Self {
        match read {
            Ok(result) => Self::Reply(result),
            Err(failure) => Self::Failed(failure, None),
        }
    }
}

fn answer(
    open_turns: &dyn OpenTurnLedger,
    directory: &Path,
    operation: &WorkspaceGitOperation,
) -> Answer {
    if matches!(operation, WorkspaceGitOperation::Status) {
        return workspace_git_gate::status_of(directory)
            .map(|status| WorkspaceGitResult::Status { status })
            .into();
    }
    if !operation.is_mutation() {
        return graph_cache::read(directory, operation).into();
    }
    let repository = match Repository::require(directory) {
        Ok(repository) => repository,
        Err(failure) => return Answer::Failed(failure, None),
    };
    let gate = workspace_git_gate::gate(repository.root());
    if operation.is_network()
        && let Err(failure) = gate.transfer(|| gent_git::transfer(directory, operation))
    {
        return Answer::Failed(failure, gent_git::status(&repository).ok());
    }
    gate.mutate(|| {
        let _removal = match operation {
            WorkspaceGitOperation::RemoveWorktree { path, .. } => {
                let removal = workspace_git_gate::occupancy::remove(&resolved(path));
                if let Err(failure) = require_unoccupied(open_turns, path) {
                    return Answer::Failed(failure, gent_git::status(&repository).ok());
                }
                Some(removal)
            }
            _ => None,
        };
        match gent_git::execute_local(directory, operation) {
            Ok(result) => Answer::Reply(result),
            Err(failure) => Answer::Failed(failure, gent_git::status(&repository).ok()),
        }
    })
}

fn resolved(path: &str) -> String {
    std::fs::canonicalize(path).map_or_else(
        |_| path.to_owned(),
        |resolved| gent_git::native(&resolved).display().to_string(),
    )
}

fn require_unoccupied(
    open_turns: &dyn OpenTurnLedger,
    worktree: &str,
) -> Result<(), WorkspaceGitFailure> {
    let open = open_turns
        .open_turn_conversations_within(worktree)
        .map_err(|error| {
            WorkspaceGitFailure::new(
                gent_types::WorkspaceGitErrorCode::GitFailed,
                format!("could not read the conversations using {worktree}: {error}"),
            )
        })?;
    let Some(first) = open.first() else {
        return Ok(());
    };
    Err(WorkspaceGitFailure::new(
        gent_types::WorkspaceGitErrorCode::WorktreeInUse,
        format!(
            "the worktree {worktree} is in use by conversation {} with an open turn in {}{}",
            first.conversation_id.0,
            first.execution_path,
            match open.len() {
                1 => String::new(),
                count => format!(" and {} more", count - 1),
            }
        ),
    ))
}

pub(crate) fn conversation_worktree(
    workspace: &Path,
    branch: &str,
) -> Result<AgentChatConversationWorktree, WorkspaceGitFailure> {
    let repository = Repository::require(workspace)?;
    let added = workspace_git_gate::gate(repository.root())
        .mutate(|| gent_git::add_worktree(&repository, branch, None))?;
    if !Path::new(&added.path).is_dir() {
        return Err(WorkspaceGitFailure::new(
            gent_types::WorkspaceGitErrorCode::GitFailed,
            format!("the worktree {} does not exist on disk", added.path),
        ));
    }
    Ok(AgentChatConversationWorktree {
        path: added.path,
        branch: branch.to_owned(),
    })
}

fn resolve<L>(
    coordinator: &Coordinator<L>,
    request_id: String,
    workspace_path: &str,
) -> Result<WorkspaceGitFrame, AgentChatIntentError>
where
    L: Ledger + WorkspaceLedger,
{
    require_directory(workspace_path)?;
    let workspace = CanonicalWorkspace::from_path(Path::new(workspace_path))
        .map_err(|error| rejected(format!("workspace path is unavailable: {error:?}")))?;
    let record = workspace.record().clone();
    if coordinator
        .workspace(&record.workspace_id)
        .map_err(rejected)?
        .is_none()
    {
        coordinator.create_workspace(&record).map_err(rejected)?;
    }
    Ok(WorkspaceGitFrame::Resolved {
        request_id,
        workspace_id: record.workspace_id,
        canonical_path: record.canonical_path,
    })
}

#[path = "workspace_git_graph_cache.rs"]
pub(crate) mod graph_cache;

#[cfg(test)]
#[path = "workspace_git_api_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "worktree_conversation_transport_tests.rs"]
mod worktree_conversation_tests;

#[cfg(test)]
#[path = "worktree_removal_tests.rs"]
mod worktree_removal_tests;
