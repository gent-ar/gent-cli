use gent_ports::LedgerError;
use gent_types::AgentChatSelectionSwitch;
use rusqlite::{OptionalExtension, Transaction};

use super::super::queries::storage_error;

pub(super) fn record_cleared(
    transaction: &Transaction<'_>,
    switch: &AgentChatSelectionSwitch,
) -> Result<(), LedgerError> {
    let command = transaction
        .query_row(
            "SELECT 1 FROM events WHERE event_id = ?1 AND kind = 'agentChatCommandResolved' AND json_extract(payload, '$.resolved.intent') = 'clearContext'",
            [format!("agent-chat-command:{}", switch.receipt_id.0)],
            |_| Ok(gent_types::ContextClearCommand::Clear),
        )
        .optional()
        .map_err(storage_error)?;
    super::super::agent_chat_queue_activity::append_activity(
        transaction,
        format!("agent-chat-context-cleared:{}", switch.idempotency_key),
        switch.receipt_id.clone(),
        "agentChatContextActivity",
        gent_types::ConversationActivityFact::ContextCleared {
            scope: gent_types::ConversationActivityScope {
                conversation_id: switch.conversation_id.0.clone(),
                run_id: switch.run_id.0.clone(),
                turn_id: format!("context-cleared:{}", switch.receipt_id.0),
                host_epoch: switch.host_epoch,
                cursor: 0,
            },
            command,
        },
    )
}
