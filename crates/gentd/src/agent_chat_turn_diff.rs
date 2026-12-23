use std::path::Path;

use gent_ports::AgentChatCheckpointLedger;
use gent_runtime::RuntimeError;
use gent_store::SqliteLedger;
use gent_types::AgentChatCheckpointBoundary;

use crate::agent_chat_intent_error::AgentChatIntentError;

pub(super) fn read(
    ledger: &SqliteLedger,
    conversation_id: &str,
    turn_id: &str,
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
    let (Some(start), Some(end), Some(workspace)) = (
        commit(AgentChatCheckpointBoundary::TurnStart)?,
        commit(AgentChatCheckpointBoundary::TurnEnd)?,
        ledger
            .conversation_workspace_path(conversation_id)
            .map_err(RuntimeError::Ledger)?,
    ) else {
        return Err(unavailable("the changes of this turn are not stored"));
    };
    gent_git::diff_between(Path::new(&workspace), &start, &end)
        .map_err(|failure| unavailable(&failure.message))
}

fn unavailable(message: &str) -> AgentChatIntentError {
    AgentChatIntentError::coded("turnDiffUnavailable", message)
}

#[cfg(test)]
#[path = "diff_transport_tests.rs"]
pub(crate) mod transport_tests;
