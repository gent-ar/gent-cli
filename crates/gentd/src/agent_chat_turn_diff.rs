use std::path::Path;

use gent_git::workspace_changes::changes_between;
use gent_ports::AgentChatCheckpointLedger;
use gent_protocol::TurnDiffStart;
use gent_runtime::RuntimeError;
use gent_store::SqliteLedger;
use gent_types::{AgentChatCheckpointBoundary, WorkspaceGitFailure};

use crate::agent_chat_intent_error::AgentChatIntentError;

pub(super) fn read(
    ledger: &SqliteLedger,
    conversation_id: &str,
    turn_id: &str,
    from: TurnDiffStart,
    path: Option<&str>,
) -> Result<(String, bool), AgentChatIntentError> {
    let checkpoints = ledger
        .list_file_checkpoints(conversation_id)
        .map_err(RuntimeError::Ledger)?;
    let commit = |boundary| {
        checkpoints
            .iter()
            .find(|saved| saved.boundary == boundary && saved.turn_id.as_deref() == Some(turn_id))
            .map(|saved| ledger.checkpoint_commit(&saved.checkpoint_id))
            .transpose()
            .map_err(RuntimeError::Ledger)
            .map(|commit| commit.flatten().flatten())
    };
    let start = match from {
        TurnDiffStart::TurnStart => commit(AgentChatCheckpointBoundary::TurnStart)?,
        TurnDiffStart::ConversationStart => ledger
            .workspace_baseline(conversation_id)
            .map_err(RuntimeError::Ledger)?,
    };
    let (Some(start), Some(end), Some(workspace)) = (
        start,
        commit(AgentChatCheckpointBoundary::TurnEnd)?,
        ledger
            .conversation_workspace_path(conversation_id)
            .map_err(RuntimeError::Ledger)?,
    ) else {
        return Err(AgentChatIntentError::coded(
            "turnDiffUnavailable",
            "the changes of this turn are not stored",
        ));
    };
    let workspace = Path::new(&workspace);
    if let Some(path) = path
        && !changes_between(workspace, &start, &end)
            .map_err(git_failed)?
            .files
            .iter()
            .any(|change| change.path == path)
    {
        return Err(AgentChatIntentError::coded(
            "turnDiffPathNotChanged",
            "this file is not among the changes of this range",
        ));
    }
    gent_git::diff_between(workspace, &start, &end, path).map_err(git_failed)
}

fn git_failed(failure: WorkspaceGitFailure) -> AgentChatIntentError {
    AgentChatIntentError::coded("turnDiffGitFailed", &failure.message)
}

#[cfg(test)]
#[path = "diff_transport_tests.rs"]
pub(crate) mod transport_tests;

#[cfg(test)]
#[path = "turn_diff_range_tests.rs"]
mod range_tests;
