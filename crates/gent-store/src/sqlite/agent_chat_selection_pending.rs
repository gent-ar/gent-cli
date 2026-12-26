use gent_ports::LedgerError;
use gent_types::{
    AgentChatSelection, AgentChatSelectionApplication, AgentChatSelectionPending,
    AgentChatSelectionPendingReason,
};
use rusqlite::Connection;

use super::cached_statements::first_row;

const LATEST_UPDATE: &str = "SELECT json_extract(p.payload, '$.activity.state'), json_extract(p.payload, '$.activity.previous'), json_extract(p.payload, '$.activity.turnId') FROM agent_chat_projection_events p INDEXED BY agent_chat_projection_events_by_activity_type WHERE p.conversation_id = ?1 AND p.kind = 'activity' AND json_extract(p.payload, '$.activity.type') = 'selectionUpdated' AND json_extract(p.payload, '$.activity.runId') = ?2 ORDER BY p.cursor DESC LIMIT 1";
const SWITCH_CLEARED: &str = "SELECT context_policy = 'clear' FROM agent_chat_selection_switch_receipts WHERE run_id = ?1 AND parent_run_id = ?2";

pub(super) fn pending(
    connection: &Connection,
    conversation_id: &str,
    current_run_id: &str,
    earlier_running: Option<(String, AgentChatSelection)>,
) -> Result<Option<AgentChatSelectionPending>, LedgerError> {
    if let Some((running_run_id, running_selection)) = earlier_running {
        let cleared = first_row(
            connection,
            SWITCH_CLEARED,
            [current_run_id, running_run_id.as_str()],
            |row| row.get(0),
        )?
        .unwrap_or(false);
        return Ok(Some(AgentChatSelectionPending {
            reason: if cleared {
                AgentChatSelectionPendingReason::ContextClear
            } else {
                AgentChatSelectionPendingReason::ProviderChange
            },
            running_selection,
        }));
    }
    let Some((state, previous, turn_id)) = first_row(
        connection,
        LATEST_UPDATE,
        [conversation_id, current_run_id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        },
    )?
    else {
        return Ok(None);
    };
    let reason = match serde_json::from_value(serde_json::Value::String(state))
        .map_err(|error| LedgerError::Storage(error.to_string()))?
    {
        AgentChatSelectionApplication::Applying => AgentChatSelectionPendingReason::Applying,
        AgentChatSelectionApplication::NextTurn => {
            AgentChatSelectionPendingReason::ProviderAppliesNextTurn
        }
        AgentChatSelectionApplication::Applied | AgentChatSelectionApplication::Failed => {
            return Ok(None);
        }
    };
    let open = first_row(
        connection,
        &format!(
            "SELECT 1 FROM turns t WHERE t.turn_id = ?1 AND {}",
            super::liveness::turn_open("t")
        ),
        [&turn_id],
        |_| Ok(()),
    )?;
    Ok(open
        .map(|()| serde_json::from_str(&previous))
        .transpose()
        .map_err(|error| LedgerError::Storage(error.to_string()))?
        .map(|running_selection| AgentChatSelectionPending {
            reason,
            running_selection,
        }))
}
