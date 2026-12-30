use gent_git::MAX_DIFF_BYTES;
use gent_ports::AgentChatCheckpointLedger;
use gent_protocol::TurnDiffStart;
use gent_runtime::RuntimeError;
use gent_store::SqliteLedger;
use gent_types::AgentChatCheckpointBoundary;

use super::file_edits::FileEdits;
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
    let position = |boundary| {
        checkpoints
            .iter()
            .find(|saved| saved.boundary == boundary && saved.turn_id.as_deref() == Some(turn_id))
            .map(|saved| ledger.checkpoint_position(&saved.checkpoint_id))
            .transpose()
            .map(Option::flatten)
            .map_err(RuntimeError::Ledger)
    };
    let (Some(start), Some(end), Some(workspace)) = (
        position(AgentChatCheckpointBoundary::TurnStart)?,
        position(AgentChatCheckpointBoundary::TurnEnd)?,
        ledger
            .conversation_workspace_path(conversation_id)
            .map_err(RuntimeError::Ledger)?,
    ) else {
        return Err(AgentChatIntentError::coded(
            "turnDiffUnavailable",
            "the changes of this turn are not stored",
        ));
    };
    let edits = FileEdits::of(ledger, conversation_id, &workspace);
    let mut patches = match from {
        TurnDiffStart::TurnStart => edits.patches(start, end),
        TurnDiffStart::ConversationStart => edits.conversation_patches(end),
    }
    .map_err(RuntimeError::Ledger)?;
    if let Some(path) = path {
        patches.retain(|changed, _| changed == path);
        if patches.is_empty() {
            return Err(AgentChatIntentError::coded(
                "turnDiffPathNotChanged",
                "this file is not among the changes of this range",
            ));
        }
    }
    let mut text = patches.into_values().collect::<String>();
    let truncated = text.len() > MAX_DIFF_BYTES;
    let end = (0..=MAX_DIFF_BYTES.min(text.len()))
        .rev()
        .find(|end| text.is_char_boundary(*end))
        .unwrap_or_default();
    text.truncate(end);
    Ok((text, truncated))
}

#[cfg(test)]
#[path = "diff_transport_tests.rs"]
pub(crate) mod transport_tests;

#[cfg(test)]
#[path = "turn_diff_range_tests.rs"]
mod range_tests;
